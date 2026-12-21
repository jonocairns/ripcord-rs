//! One bounded capture queue per open microphone. The device callback never
//! waits for inference, and the worker never holds the echo reference while
//! running the model.

use std::{
    io::Write as _,
    sync::{Arc, Mutex, mpsc},
};

use anyhow::{Context as _, Result};
use sherpa_onnx::{OnlineSpeechDenoiser, OnlineSpeechDenoiserConfig};

use super::{AudioProcessingModule, CHUNK, RATE, Resample};

/// A quick release/repress must invalidate even a frame already in inference.
#[derive(Default)]
pub(super) struct Gate {
    pub advanced: bool,
    pub apm: Option<Arc<Mutex<AudioProcessingModule>>>,
    generation: u64,
}

impl Gate {
    pub fn set(&mut self, on: bool) {
        if on && self.apm.is_none() {
            // WebRTC's suppression can retain a tail well past its nominal
            // delay. Start each burst with fresh state off the device thread.
            self.apm = Some(Arc::new(Mutex::new(AudioProcessingModule::new(
                true,
                true,
                true,
                !self.advanced,
            ))));
            self.generation += 1;
        } else if !on {
            self.apm = None;
        }
    }

    pub fn current(&self) -> Option<u64> {
        self.apm.as_ref().map(|_| self.generation)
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
    let mut previous = 0;
    move |data, delay_ms| {
        let (generation, apm) = {
            let gate = gate.lock().unwrap();
            let Some(apm) = &gate.apm else { return };
            (gate.generation, apm.clone())
        };
        if generation != previous {
            // Drop the device buffer straddling unmute, the partial frame
            // and any samples left in the resampler from the previous burst.
            pending.clear();
            to_48k = Resample::new(rate, RATE);
            previous = generation;
            return;
        }
        for frame in data.chunks(channels) {
            let mono = frame.iter().sum::<f32>() / channels as f32;
            pending.push((mono.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
        }
        while pending.len() >= to_48k.chunk() {
            let raw: Vec<i16> = pending.drain(..to_48k.chunk()).collect();
            let mut chunk = to_48k.convert(&raw);
            {
                let mut apm = apm.lock().unwrap();
                let _ = apm.set_stream_delay_ms(delay_ms);
                let _ = apm.process_stream(&mut chunk, RATE as i32, 1);
            }
            let _ = mic.try_send((generation, chunk));
        }
    }
}

pub(super) fn start(
    gate: Arc<Mutex<Gate>>,
    filter: Option<OnlineSpeechDenoiser>,
    mut publish: impl FnMut(Vec<i16>) + Send + 'static,
) -> Result<Input> {
    // Allow a device to deliver several 10 ms chunks in one callback, but
    // never let slow inference build up a growing backlog of speech.
    let (tx, rx) = mpsc::sync_channel::<(u64, Vec<i16>)>(5);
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
                // Serialize only the final synchronous handoff with mute. A mute
                // can take effect immediately, even mid-inference.
                let gate = gate.lock().unwrap();
                if gate.current() == Some(generation) {
                    publish(chunk);
                }
            }
        })?;
    Ok(tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn mute_discards_partial_queued_and_delayed_audio_even_on_quick_repress() {
        check_mute(None);
        check_mute(Some(load_filter().unwrap()));
    }

    fn check_mute(filter: Option<OnlineSpeechDenoiser>) {
        let gate = Arc::new(Mutex::new(Gate::default()));
        let (tx, rx) = mpsc::channel();
        gate.lock().unwrap().advanced = filter.is_some();
        let input = start(gate.clone(), filter, move |chunk| {
            tx.send(chunk).unwrap();
        })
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
        for muted_frames in [20, 0] {
            gate.lock().unwrap().set(false);
            gate.lock().unwrap().set(true);
            let apm = gate.lock().unwrap().apm.clone().unwrap();
            let mut peak = 0;
            for (i, frame) in frames.iter().enumerate() {
                apm.lock()
                    .unwrap()
                    .process_reverse_stream(&mut [0; CHUNK], RATE as i32, 1)
                    .unwrap();
                capture(frame, 20);
                if i > 0 {
                    peak = peak.max(receive_peak());
                }
            }
            assert!(peak > 10, "the filter must actually produce audio: {peak}");
            capture(&tone[..100], 20);
            let stale = gate.lock().unwrap().current().unwrap();
            gate.lock().unwrap().set(false);
            for frame in &frames[..muted_frames] {
                capture(frame, 20);
            }
            gate.lock().unwrap().set(true);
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
