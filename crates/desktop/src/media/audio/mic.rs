//! One bounded capture queue per open microphone. The device callback never
//! waits for inference, and the worker never holds the echo reference while
//! running the model.

use std::{
    collections::VecDeque,
    io::Write as _,
    sync::{Arc, Mutex, mpsc},
};

use anyhow::{Context as _, Result};
use sherpa_onnx::{OnlineSpeechDenoiser, OnlineSpeechDenoiserConfig};
use tokio::sync::watch;

use super::{AudioProcessingModule, CHUNK, Processing, RATE, Resample};

impl Processing {
    fn apm(self, advanced: bool) -> AudioProcessingModule {
        AudioProcessingModule::new(
            self.echo_cancellation,
            self.automatic_gain_control,
            true, // high-pass filter
            self.noise_suppression && !advanced,
        )
    }
}

/// A quick release/repress must invalidate even a frame already in inference.
#[derive(Default)]
pub(super) struct Gate {
    apm: Option<AudioProcessingModule>,
    processing: Processing,
    advanced: bool,
    reference: VecDeque<[i16; CHUNK]>,
    delay_ms: i32,
    permit: Option<watch::Receiver<()>>,
    generation: u64,
    dropped: u32,
    was_slow: bool,
}

impl Gate {
    pub fn enqueue(&mut self, mic: &Input, generation: u64, chunk: Vec<i16>) {
        if mic.try_send((generation, chunk)).is_err() {
            self.dropped += 1;
        }
    }

    /// Require at least 100 ms lost in each of two consecutive 2 s ticks.
    pub fn overloaded(&mut self) -> bool {
        let slow = std::mem::take(&mut self.dropped) >= 10;
        let previous = std::mem::replace(&mut self.was_slow, slow);
        self.advanced && slow && previous
    }

    pub fn render(&mut self, chunk: &[i16]) {
        let Some(apm) = &mut self.apm else { return };
        let mut frame: [i16; CHUNK] = chunk.try_into().unwrap();
        // Once playback starts, keep the learned path even across silent gaps
        // between speakers. A fresh canceller can suppress both sides of a call.
        if !self.reference.is_empty() || frame.iter().any(|&sample| sample != 0) {
            if self.reference.len() == 10 {
                self.reference.pop_front();
            }
            self.reference.push_back(frame);
        }
        let _ = apm.process_reverse_stream(&mut frame, RATE as i32, 1);
    }

    pub fn set(&mut self, permit: Option<watch::Receiver<()>>) {
        if permit.is_none() || self.current().is_some() {
            self.permit = permit;
            return;
        }
        let Some(apm) = &mut self.apm else { return };
        if self.reference.is_empty() {
            // Before first playback there's no echo path to preserve, and
            // priming with silence alone can drive gain into clipping.
            *apm = self.processing.apm(self.advanced);
        } else {
            // Loud mic input can ring for 40 hops. Drain both streams together
            // off the device thread, ending with the last 100 ms of playback
            // to restore delay alignment without losing the learned echo path.
            let silence = std::iter::repeat_n([0; CHUNK], 50 - self.reference.len());
            for mut far in silence.chain(self.reference.iter().copied()) {
                let _ = apm.process_reverse_stream(&mut far, RATE as i32, 1);
                let _ = apm.set_stream_delay_ms(self.delay_ms);
                let _ = apm.process_stream(&mut [0; CHUNK], RATE as i32, 1);
            }
        }
        self.generation += 1;
        self.permit = permit;
    }

    pub fn current(&self) -> Option<u64> {
        (!self.permit.as_ref()?.has_changed().unwrap_or(true)).then_some(self.generation)
    }
}

pub(super) fn load_filter() -> Result<OnlineSpeechDenoiser> {
    // The native API takes a path and reads the model at creation. Keep the
    // packaged bytes authoritative; no download or persistent cache.
    let mut model = tempfile::NamedTempFile::new()?;
    model.write_all(include_bytes!(
        "../../../../../assets/voice-filter/dpdfnet8_48khz_hr.onnx"
    ))?;
    // Windows needs the writer closed before ONNX Runtime reopens the file.
    // Keep the path guard alive through creation so it still cleans up on error.
    let model_path = model.into_temp_path();
    let mut config = OnlineSpeechDenoiserConfig::default();
    config.model.dpdfnet.model = Some(model_path.to_str().context("invalid model path")?.into());
    let filter = OnlineSpeechDenoiser::create(&config).context("could not load DPDFNet")?;
    anyhow::ensure!(
        filter.sample_rate() == RATE as i32 && filter.frame_shift_in_samples() == CHUNK as i32
    );
    Ok(filter)
}

pub(super) type Input = mpsc::SyncSender<(u64, Vec<i16>)>;

pub(super) fn capture(
    mic: Input,
    gate: Arc<Mutex<Gate>>,
    rate: u32,
    channels: usize,
) -> impl FnMut(&[f32], i32) {
    let mut to_48k = Resample::new(rate, RATE);
    let mut pending = Vec::with_capacity(CHUNK * 4);
    let mut previous = None;
    move |data, delay_ms| {
        let generation = gate.lock().unwrap().current();
        let opening = generation.is_some() && generation != previous;
        previous = generation;
        if opening {
            // Drop the device buffer straddling unmute, the partial frame
            // and any samples left in the resampler from the previous burst.
            pending.clear();
            to_48k = Resample::new(rate, RATE);
            pending.resize(data.len() / channels, 0);
        } else {
            for frame in data.chunks(channels) {
                let mono = frame.iter().sum::<f32>() / channels as f32;
                pending.push((mono.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
            }
        }
        while pending.len() >= to_48k.chunk() {
            let raw: Vec<i16> = pending.drain(..to_48k.chunk()).collect();
            let mut chunk = to_48k.convert(&raw);
            // A callback already in progress must not refill a drained APM.
            let mut gate = gate.lock().unwrap();
            if gate.current() != generation || opening && gate.reference.is_empty() {
                return;
            }
            gate.delay_ms = delay_ms;
            let Some(apm) = &mut gate.apm else { return };
            let _ = apm.set_stream_delay_ms(delay_ms);
            let _ = apm.process_stream(&mut chunk, RATE as i32, 1);
            if !opening && let Some(generation) = generation {
                gate.enqueue(&mic, generation, chunk);
            }
        }
    }
}

pub(super) fn start(
    gate: Arc<Mutex<Gate>>,
    rx: mpsc::Receiver<(u64, Vec<i16>)>,
    processing: Processing,
    filter: Option<OnlineSpeechDenoiser>,
    mut publish: impl FnMut(Vec<i16>) + Send + 'static,
) -> Result<()> {
    {
        let mut gate = gate.lock().unwrap();
        gate.processing = processing;
        gate.advanced = filter.is_some();
        gate.apm = Some(processing.apm(gate.advanced));
    }
    std::thread::Builder::new()
        .name("ripcord-mic".into())
        .spawn(move || {
            let mut previous = None;
            for (generation, mut chunk) in rx {
                if gate.lock().unwrap().current() != Some(generation) {
                    continue;
                }
                if let Some(filter) = &filter {
                    if previous != Some(generation) {
                        // Reset, never flush: discard the overlap and recurrent state.
                        filter.reset();
                        previous = Some(generation);
                    }
                    let input: [f32; CHUNK] = std::array::from_fn(|i| chunk[i] as f32 / 32768.);
                    let output = filter.run(&input, RATE as i32);
                    // The first hop primes the overlap and returns no samples.
                    if output.samples.len() != CHUNK
                        || !output.samples.iter().all(|x| x.is_finite())
                    {
                        chunk.fill(0);
                    } else {
                        for (sample, enhanced) in chunk.iter_mut().zip(output.samples) {
                            *sample = (enhanced * 32768.) as i16;
                        }
                    }
                }
                // Serialize only the final synchronous handoff with both
                // device shutdown and a stop sent directly from the UI.
                let gate = gate.lock().unwrap();
                let _handoff = gate.permit.as_ref().map(watch::Receiver::borrow);
                if gate.current() == Some(generation) {
                    publish(chunk);
                }
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn only_sustained_advanced_queue_loss_triggers_fallback() {
        let (input, _rx) = mpsc::sync_channel(1);
        let mut gate = Gate {
            advanced: true,
            ..Default::default()
        };
        gate.enqueue(&input, 1, vec![0; CHUNK]);
        for (lost, fallback) in [(10, false), (9, false), (10, false), (10, true)] {
            for _ in 0..lost {
                gate.enqueue(&input, 1, vec![0; CHUNK]);
            }
            assert_eq!(gate.overloaded(), fallback);
        }
    }

    #[test]
    fn the_first_second_after_unmute_still_cancels_playback() {
        let residual = rms(&simulate_echo(false, Processing::default()));
        assert!(residual < 100., "residual echo RMS: {residual}");
        let without = rms(&simulate_echo(
            false,
            Processing {
                echo_cancellation: false,
                ..Default::default()
            },
        ));
        assert!(without > 500., "echo cancellation still active: {without}");
    }

    #[test]
    fn quiet_unmute_keeps_local_speech_when_playback_resumes() {
        let out = simulate_echo(true, Processing::default());
        // The first 10 ms device buffer straddles unmute and is discarded.
        assert!(out[..9 * CHUNK].iter().all(|x| x.saturating_abs() <= 1));
        // Measure 100–300 ms into the overlap, after playback has reached the mic.
        let overlap = &out[59 * CHUNK..79 * CHUNK];
        let level = rms(overlap);
        assert!(level > 1000., "lost near speech: {level}");
        assert!(overlap.iter().all(|x| x.saturating_abs() < i16::MAX));
    }

    fn rms(frame: &[i16]) -> f64 {
        (frame.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / frame.len() as f64).sqrt()
    }

    #[test]
    fn default_monitor_keeps_local_speech_with_headphones() {
        let gate = Arc::new(Mutex::new(Gate::default()));
        let (tx, rx) = mpsc::channel();
        let (input, queue) = mpsc::sync_channel(5);
        start(
            gate.clone(),
            queue,
            Processing::default(),
            None,
            move |chunk| tx.send(chunk).unwrap(),
        )
        .unwrap();
        let mut capture = capture(input, gate.clone(), RATE, 1);
        let stop = watch::Sender::new(());
        gate.lock().unwrap().set(Some(stop.subscribe()));
        capture(&[0.; CHUNK], 30);
        // Render the processed voice 30 ms later, with no acoustic echo
        // in the microphone. Check the third second, after APM adaptation.
        let mut history = VecDeque::from(vec![vec![0; CHUNK]; 3]);
        let mut out = Vec::new();
        for i in 0..300 {
            gate.lock().unwrap().render(&history.pop_front().unwrap());
            let near = std::array::from_fn::<_, CHUNK, _>(|j| {
                let t = ((i % 100) * CHUNK + j) as f32 / RATE as f32;
                let phase = std::f32::consts::TAU * (140. + 50. * t) * t;
                0.08 * (phase.sin() + (3. * phase).sin() + 0.5 * (9. * phase).sin())
            });
            capture(&near, 30);
            let chunk = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            if i >= 200 {
                out.extend_from_slice(&chunk);
            }
            history.push_back(chunk);
        }
        assert!(rms(&out) > 1000., "lost monitored speech: {}", rms(&out));
    }

    fn simulate_echo(quiet: bool, processing: Processing) -> Vec<i16> {
        let gate = Arc::new(Mutex::new(Gate::default()));
        let (tx, rx) = mpsc::channel();
        let (input, queue) = mpsc::sync_channel(5);
        start(gate.clone(), queue, processing, None, move |chunk| {
            tx.send(chunk).unwrap()
        })
        .unwrap();
        let mut capture = capture(input, gate.clone(), RATE, 1);
        // Learn a 30 ms echo for five seconds, then mute for one. In the
        // quiet case the other speaker joins 500 ms after we unmute.
        let mut seed = 17u32;
        let mut history = VecDeque::from([[0; CHUNK]; 3]);
        let mut out = Vec::new();
        let mut low = 0;
        let stop = watch::Sender::new(());
        for i in 0..700 {
            if i == 0 || i == 500 || i == 600 {
                gate.lock()
                    .unwrap()
                    .set((i != 500).then(|| stop.subscribe()));
            }
            let mut far = std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = seed as i32 >> 17;
                low = (7 * low + noise) / 8;
                if quiet { low as i16 } else { noise as i16 }
            });
            if quiet && (500..650).contains(&i) {
                far.fill(0);
            }
            gate.lock().unwrap().render(&far);
            history.push_back(far);
            let mut echo = history.pop_front().unwrap().map(|s| s as f32 / 65536.);
            // A loud local tone during mute must not leak through on unmute.
            if (580..600).contains(&i) {
                for (j, sample) in echo.iter_mut().enumerate() {
                    *sample += 0.6 * (std::f32::consts::TAU * j as f32 / 120.).sin();
                }
            }
            if quiet && (610..680).contains(&i) {
                for (j, sample) in echo.iter_mut().enumerate() {
                    let t = ((i - 610) * CHUNK + j) as f32 / RATE as f32;
                    let phase = std::f32::consts::TAU * (140. + 100. * t) * t;
                    *sample += 0.08 * (phase.sin() + (3. * phase).sin());
                }
            }
            capture(&echo, 30);
            if (1..500).contains(&i) || i > 600 {
                let frame = rx.recv_timeout(Duration::from_secs(2)).unwrap();
                if i > 600 {
                    out.extend(frame);
                }
            }
        }
        out
    }

    #[test]
    fn mute_discards_partial_queued_and_delayed_audio_even_on_quick_repress() {
        check_mute(None);
        check_mute(Some(load_filter().unwrap()));
    }

    fn check_mute(filter: Option<OnlineSpeechDenoiser>) {
        let gate = Arc::new(Mutex::new(Gate::default()));
        let (tx, rx) = mpsc::channel();
        let (input, queue) = mpsc::sync_channel(5);
        start(
            gate.clone(),
            queue,
            Processing::default(),
            filter,
            move |chunk| {
                tx.send(chunk).unwrap();
            },
        )
        .unwrap();
        let mut capture = capture(input.clone(), gate.clone(), 24_000, 1);
        // A pitched harmonic sweep survives the filter, unlike a steady sine.
        let tone: Vec<f32> = (0..4800)
            .map(|i| {
                let t = i as f32 / 24_000.;
                let phase = std::f32::consts::TAU * (140. + 100. * t) * t;
                0.3 * phase.sin() + 0.4 * (3. * phase).sin() + 0.2 * (9. * phase).sin()
            })
            .collect();
        let (frames, _) = tone.as_chunks::<240>();
        let receive_peak = || {
            rx.recv_timeout(Duration::from_secs(2))
                .unwrap()
                .into_iter()
                .map(i16::saturating_abs)
                .max()
                .unwrap()
        };
        let stop = watch::Sender::new(());
        for muted_frames in [20, 0] {
            gate.lock().unwrap().set(None);
            gate.lock().unwrap().set(Some(stop.subscribe()));
            let mut peak = 0;
            for (i, frame) in frames.iter().enumerate() {
                gate.lock().unwrap().render(&[0; CHUNK]);
                capture(frame, 20);
                if i > 0 {
                    peak = peak.max(receive_peak());
                }
            }
            assert!(peak > 10, "the filter must actually produce audio: {peak}");
            capture(&tone[..100], 20);
            let stale = gate.lock().unwrap().current().unwrap();
            let queued_open = stop.subscribe();
            stop.send_replace(());
            gate.lock().unwrap().set(Some(queued_open));
            assert!(gate.lock().unwrap().current().is_none());
            for frame in &frames[..muted_frames] {
                capture(frame, 20);
            }
            gate.lock().unwrap().set(Some(stop.subscribe()));
            input.send((stale, vec![30000; CHUNK])).unwrap();
            capture(&tone[..240], 20); // one device buffer straddles the gate
            for i in 0..18 {
                capture(&[0.; 240], 20);
                let peak = receive_peak();
                assert!(peak <= 1, "muted_frames={muted_frames} hop={i} peak={peak}");
            }
        }
    }
}
