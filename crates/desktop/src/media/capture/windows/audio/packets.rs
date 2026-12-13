use super::CHUNK;

/// Owns the samples across ReleaseBuffer; at most one partial chunk remains
/// after emission, regardless of how the audio engine splits packets.
#[derive(Default)]
pub(super) struct Packets(Vec<i16>);

impl Packets {
    pub(super) fn append(&mut self, samples: &[i16]) {
        self.0.extend_from_slice(samples);
    }

    pub(super) fn silence(&mut self, frames: usize) {
        self.0.resize(self.0.len() + frames, 0);
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn emit(&mut self, mut send: impl FnMut(&[i16])) {
        let mut chunks = self.0.chunks_exact(CHUNK);
        for chunk in &mut chunks {
            send(chunk);
        }
        let consumed = self.0.len() - chunks.remainder().len();
        self.0.drain(..consumed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_packets_preserve_order_and_only_emit_full_ten_ms_chunks() {
        let mut packets = Packets::default();
        let mut output = Vec::new();
        let mut send = |chunk: &[i16]| {
            assert_eq!(chunk.len(), 480);
            output.extend_from_slice(chunk);
        };
        packets.append(&[42; 17]);
        packets.emit(|_| panic!("partial chunk"));
        packets.silence(945);
        packets.emit(&mut send);
        let tail: Vec<i16> = (-238..240).collect();
        packets.append(&tail);
        packets.emit(send);
        assert_eq!(output, [&[42; 17][..], &[0; 945], &tail].concat());
    }
}
