//! Bluetooth BR/EDR CVSD (Continuously Variable Slope Delta) speech codec.
//!
//! Reference: Bluetooth Core Specification v5.4, Vol 2, Part B, §9 (CVSD Coding).
//! Converts between signed 16-bit PCM samples (64 kHz over-sampled air rate,
//! or 8 kHz upsampled externally) and packed 1-bit delta-modulated SCO payload
//! bytes (LSB first per octet, matching the HCI air-mode 0x02 bitstream).

/// CVSD parameters from Vol 2, Part B, §9.1–§9.3 (Table 9.1).
const J_MASK: u8 = 0x07; // last J = 3 output bits (syllabic coincidence check)
const DELTA_MIN: i32 = 10;
const DELTA_MAX: i32 = 1280;
const X_MIN: i32 = -32768;
const X_MAX: i32 = 32767;
/// Leak factor h = 1 - 1/32 (BETA = 5).
const BETA: i32 = 5;
/// Step decay factor 1 - 1/1024 (ALPHA = 10).
const ALPHA: i32 = 10;

/// Streaming CVSD encoder/decoder state (one direction).
#[derive(Clone, Debug)]
pub struct Cvsd {
    x_hat: i32,
    delta: i32,
    shift: u8,
}

impl Default for Cvsd {
    fn default() -> Self {
        Self::new()
    }
}

impl Cvsd {
    pub const fn new() -> Self {
        Self { x_hat: 0, delta: DELTA_MIN, shift: 0 }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Update step size and reconstructed sample for one air bit (`0` = negative step, `1` = positive step).
    #[inline]
    fn step(&mut self, bit: u8) {
        self.shift = ((self.shift << 1) | (bit & 1)) & J_MASK;
        let same = self.shift == 0 || self.shift == J_MASK;
        if same {
            self.delta = (self.delta + DELTA_MIN).min(DELTA_MAX);
        } else {
            self.delta = (self.delta - (self.delta >> ALPHA)).max(DELTA_MIN);
        }
        let decayed = self.x_hat - (self.x_hat >> BETA);
        let next = if bit & 1 != 0 { decayed + self.delta } else { decayed - self.delta };
        self.x_hat = next.clamp(X_MIN, X_MAX);
    }

    /// Encode one 16-bit signed PCM sample into one air bit (0 or 1).
    #[inline]
    pub fn encode_sample(&mut self, sample: i16) -> u8 {
        let bit = u8::from(i32::from(sample) >= self.x_hat);
        self.step(bit);
        bit
    }

    /// Decode one air bit (0 or 1) into one 16-bit signed PCM sample.
    #[inline]
    pub fn decode_bit(&mut self, bit: u8) -> i16 {
        self.step(bit);
        self.x_hat as i16
    }

    /// Encode PCM samples into packed SCO payload bytes (LSB first per octet).
    /// Truncates any trailing samples that do not fill a whole byte.
    pub fn encode(&mut self, pcm: &[i16]) -> Vec<u8> {
        let mut out = Vec::with_capacity(pcm.len() / 8);
        for chunk in pcm.as_chunks::<8>().0 {
            let mut byte = 0u8;
            for (i, &s) in chunk.iter().enumerate() {
                byte |= self.encode_sample(s) << i;
            }
            out.push(byte);
        }
        out
    }

    /// Decode packed SCO payload bytes (LSB first per octet) into PCM samples.
    pub fn decode(&mut self, bytes: &[u8]) -> Vec<i16> {
        let mut out = Vec::with_capacity(bytes.len() * 8);
        for &b in bytes {
            for i in 0..8 {
                out.push(self.decode_bit((b >> i) & 1));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cvsd_tracks_sine_and_adapts_step_size() {
        let mut enc = Cvsd::new();
        let mut dec = Cvsd::new();
        let input: Vec<i16> = (0..256)
            .map(|i| ((i as f64 * 2.0 * std::f64::consts::PI / 64.0).sin() * 12000.0) as i16)
            .collect();
        let encoded = enc.encode(&input);
        assert_eq!(encoded.len(), 32);
        let decoded = dec.decode(&encoded);
        assert_eq!(decoded.len(), 256);
        // Step size must have adapted above DELTA_MIN during steep sine slopes.
        assert!(enc.delta > DELTA_MIN);
        assert_eq!(enc.delta, dec.delta);
        assert_eq!(enc.x_hat, dec.x_hat);
        // After warm-up, decoded wave should correlate strongly with the input.
        let mut dot = 0.0f64;
        let mut norm_in = 0.0f64;
        let mut norm_out = 0.0f64;
        for (&x, &y) in input[64..].iter().zip(&decoded[64..]) {
            dot += f64::from(x) * f64::from(y);
            norm_in += f64::from(x) * f64::from(x);
            norm_out += f64::from(y) * f64::from(y);
        }
        let corr = dot / (norm_in * norm_out).sqrt();
        assert!(corr > 0.90, "expected strong CVSD correlation, got {corr:.3}");
    }

    #[test]
    fn cvsd_silence_stays_bounded_and_reset_clears_state() {
        let mut enc = Cvsd::new();
        let bits = enc.encode(&[0i16; 64]);
        let mut dec = Cvsd::new();
        let out = dec.decode(&bits);
        assert!(out.iter().all(|&s| s.abs() <= DELTA_MIN as i16 * 2));
        enc.reset();
        assert_eq!((enc.x_hat, enc.delta, enc.shift), (0, DELTA_MIN, 0));
    }
}
