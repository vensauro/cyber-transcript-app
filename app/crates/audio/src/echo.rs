//! Takes the computer's sound out of the microphone's, for when no headphones are used.

/// 128 ms at 16 kHz: the way from the sound card through the room into the microphone.
const TAPS: usize = 2048;
const BLOCK: usize = 160;

/// Blocks over which filters are compared: a quarter of a second.
const TRIAL: usize = 25;

/// Learns how the computer sounds in the microphone and subtracts that. What was learned is used
/// only after it has proven itself on sound that came later, so people talking at once, or a
/// microphone that hears no echo at all, spoil nothing.
pub struct Echo {
    learning: Vec<f32>,
    tried: Vec<f32>,
    used: Vec<f32>,
    /// The computer's last sound, oldest first.
    past: Vec<f32>,
    /// In this trial: the energy of the microphone, and of what the two filters leave of it.
    left: [f32; 3],
    blocks: usize,
}

impl Default for Echo {
    fn default() -> Echo {
        let none = vec![0.0; TAPS];
        Echo { learning: none.clone(), tried: none.clone(), used: none.clone(), past: none, left: [0.0; 3], blocks: 0 }
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut sum = [0.0f32; 16];
    for (a, b) in a.as_chunks::<16>().0.iter().zip(b.as_chunks::<16>().0) {
        for i in 0..16 {
            sum[i] += a[i] * b[i];
        }
    }
    sum.iter().sum()
}

impl Echo {
    /// `mic` and `computer` cover the same time, at 16 kHz. Cleans `mic`.
    pub fn clean(&mut self, mic: &mut [f32], computer: &[f32]) {
        for (mic, far) in mic.chunks_mut(BLOCK).zip(computer.chunks(BLOCK)) {
            let n = far.len().min(mic.len());
            self.past.extend_from_slice(&far[..n]);
            // The energy under the filter, kept up to date sample by sample.
            let mut energy: f32 = self.past[..TAPS].iter().map(|x| x * x).sum();
            let new: f32 = self.past[TAPS..].iter().map(|x| x * x).sum();
            if energy + new > 1e-4 {
                for (i, m) in mic[..n].iter_mut().enumerate() {
                    energy += self.past[i + TAPS].powi(2) - self.past[i].powi(2);
                    let x = &self.past[i + 1..i + 1 + TAPS];
                    let raw = *m;
                    *m = raw - dot(&self.used, x);
                    let tried = raw - dot(&self.tried, x);
                    let step = 0.5 * (raw - dot(&self.learning, x)) / (energy.max(0.0) + 1e-2);
                    self.learning.iter_mut().zip(x).for_each(|(w, x)| *w += step * x);
                    for (l, v) in self.left.iter_mut().zip([raw, *m, tried]) {
                        *l += v * v;
                    }
                }
                self.blocks += 1;
            }
            self.past.drain(..n);
            if self.blocks == TRIAL {
                let [raw, used, tried] = std::mem::take(&mut self.left);
                self.blocks = 0;
                if tried < 0.8 * used.min(raw) {
                    std::mem::swap(&mut self.used, &mut self.tried);
                } else if used > raw * 1.1 {
                    self.used.fill(0.0);
                }
                if tried > 2.0 * raw {
                    self.learning.copy_from_slice(&self.used); // lost its way
                }
                self.tried.copy_from_slice(&self.learning);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_computer_goes_and_the_person_stays() {
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as f32 / 32768.0 - 1.0
        };
        let far: Vec<f32> = (0..160_000).map(|i| noise() * 0.3 * (1.0 + (i as f32 * 0.001).sin())).collect();
        // The person speaks from 7 to 8 s.
        let own: Vec<f32> = (0..160_000).map(|i| if (112_000..128_000).contains(&i) { 0.1 * (i as f32 * 0.07).sin() } else { 0.0 }).collect();
        let echo = |i: usize| if i < 1200 { 0.0 } else { 0.3 * far[i - 900] - 0.1 * far[i - 1200] };
        let mut mic: Vec<f32> = (0..160_000).map(|i| own[i] + echo(i)).collect();
        let mut e = Echo::default();
        mic.chunks_mut(1000).zip(far.chunks(1000)).for_each(|(m, f)| e.clean(m, f));
        let off = |r: std::ops::Range<usize>| (r.clone().map(|i| (mic[i] - own[i]).powi(2)).sum::<f32>() / r.len() as f32).sqrt();
        assert!(off(80_000..110_000) < 0.004 && off(130_000..160_000) < 0.004, "{} {}", off(80_000..110_000), off(130_000..160_000));
        assert!(off(112_000..128_000) < 0.02, "{}", off(112_000..128_000));
        // Without an echo nothing changes much.
        let mut mic = own.clone();
        Echo::default().clean(&mut mic, &far);
        assert!(mic.iter().zip(&own).all(|(a, b)| (a - b).abs() < 0.02));
    }
}
