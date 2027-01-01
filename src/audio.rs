use crate::settings::{SoundPreset, CLICK_SOUNDS};
use rand::RngExt;
use rodio::buffer::SamplesBuffer;
use rodio::{DeviceSinkBuilder, MixerDeviceSink, Source};
use std::num::NonZero;

const SAMPLE_RATE: u32 = 44100;

pub struct AudioEngine {
    sink: Option<MixerDeviceSink>,
    buffers: Vec<SamplesBuffer>,
}

impl AudioEngine {
    pub fn new() -> Self {
        let buffers = build_sound_buffers();
        let sink = DeviceSinkBuilder::open_default_sink().ok().map(|mut sink| {
            sink.log_on_drop(false);
            sink
        });
        Self { sink, buffers }
    }

    pub fn play_tap(&self, combo_heat: f32, preset: SoundPreset, volume: u8) {
        if volume == 0 {
            return;
        }
        let Some(ref sink) = self.sink else {
            return;
        };
        let source = self.buffers[preset.as_index()].clone();
        let mut rng = rand::rng();
        let jitter: f32 = rng.random_range(-0.04..0.04);
        let pitch = (1.0 + (combo_heat * 0.04).min(0.45) + jitter).max(0.8);
        let level = (0.7 + (combo_heat * 0.08).min(0.8)).min(1.5) * (volume as f32 / 100.0);

        sink.mixer().add(source.speed(pitch).amplify(level));
    }
}

fn build_sound_buffers() -> Vec<SamplesBuffer> {
    let channels = NonZero::new(1).expect("non-zero channel count");
    let sample_rate = NonZero::new(SAMPLE_RATE).expect("non-zero sample rate");
    CLICK_SOUNDS
        .iter()
        .map(|binding| SamplesBuffer::new(channels, sample_rate, (binding.samples)()))
        .collect()
}

struct SoundParams {
    duration: f32,
    base_freq: f32,
    sweep_freq: f32,
    pitch_decay: f32,
    amplitude_decay: f32,
    transient_gain: f32,
    transient_decay: f32,
    amplitude: f32,
    noise_gain: f32,
    noise_decay: f32,
}

fn next_noise(state: &mut u32) -> f32 {
    *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    ((*state >> 8) as f32 / 8_388_608.0) - 1.0
}

fn generate_samples(params: &SoundParams) -> Vec<f32> {
    let num_samples = (SAMPLE_RATE as f32 * params.duration) as usize;
    let mut pcm = Vec::with_capacity(num_samples);
    let mut noise_state = 0x9E37_79B9u32;

    for i in 0..num_samples {
        let t = i as f32 / SAMPLE_RATE as f32;
        let freq = params.base_freq + params.sweep_freq * (-t * params.pitch_decay).exp();
        let env = (-t * params.amplitude_decay).exp();
        let click_transient = (-t * params.transient_decay).exp() * params.transient_gain;
        let noise = if params.noise_gain == 0.0 {
            0.0
        } else {
            next_noise(&mut noise_state) * params.noise_gain * (-t * params.noise_decay).exp()
        };
        let signal =
            ((2.0 * std::f32::consts::PI * freq * t).sin() + click_transient) * env + noise;
        let sample = (signal * params.amplitude).clamp(-32767.0, 32767.0) / 32768.0;
        pcm.push(sample);
    }

    pcm
}

fn generate_jingle_bell_samples() -> Vec<f32> {
    let num_samples = (SAMPLE_RATE as f32 * 0.32) as usize;
    let partials = [
        (1.0f32, 1.0f32, 16.0f32),
        (1.51, 0.55, 20.0),
        (2.0, 0.40, 26.0),
        (2.67, 0.25, 34.0),
        (3.45, 0.15, 44.0),
    ];
    let strikes = [(0.0f32, 1.0f32), (0.075, 0.6f32)];
    let mut pcm = Vec::with_capacity(num_samples);
    let mut noise_state = 0x9E37_79B9u32;

    for i in 0..num_samples {
        let t = i as f32 / SAMPLE_RATE as f32;
        let white = next_noise(&mut noise_state);
        let mut signal = 0.0f32;

        for &(at, level) in &strikes {
            if t < at {
                continue;
            }
            let age = t - at;
            let mut strike = 0.0f32;
            for &(ratio, amplitude, decay) in &partials {
                strike += (2.0 * std::f32::consts::PI * 1180.0 * ratio * age).sin()
                    * amplitude
                    * (-age * decay).exp();
            }
            strike += white * 0.22 * (-age * 180.0).exp();
            signal += strike * level;
        }
        let sample = (signal * 0.2 * 26000.0).clamp(-32767.0, 32767.0) / 32768.0;
        pcm.push(sample);
    }
    pcm
}

pub(crate) fn wood_samples() -> Vec<f32> {
    generate_samples(&SoundParams {
        duration: 0.045,
        base_freq: 190.0,
        sweep_freq: 760.0,
        pitch_decay: 140.0,
        amplitude_decay: 95.0,
        transient_gain: 0.4,
        transient_decay: 600.0,
        amplitude: 26000.0,
        noise_gain: 0.0,
        noise_decay: 0.0,
    })
}

pub(crate) fn click_samples() -> Vec<f32> {
    generate_samples(&SoundParams {
        duration: 0.022,
        base_freq: 1500.0,
        sweep_freq: 1500.0,
        pitch_decay: 320.0,
        amplitude_decay: 260.0,
        transient_gain: 0.2,
        transient_decay: 1400.0,
        amplitude: 24000.0,
        noise_gain: 0.0,
        noise_decay: 0.0,
    })
}

pub(crate) fn bell_samples() -> Vec<f32> {
    generate_samples(&SoundParams {
        duration: 0.22,
        base_freq: 720.0,
        sweep_freq: 480.0,
        pitch_decay: 28.0,
        amplitude_decay: 20.0,
        transient_gain: 0.0,
        transient_decay: 100.0,
        amplitude: 16000.0,
        noise_gain: 0.0,
        noise_decay: 0.0,
    })
}

pub(crate) fn pop_samples() -> Vec<f32> {
    generate_samples(&SoundParams {
        duration: 0.075,
        base_freq: 90.0,
        sweep_freq: 420.0,
        pitch_decay: 110.0,
        amplitude_decay: 50.0,
        transient_gain: 0.1,
        transient_decay: 800.0,
        amplitude: 27000.0,
        noise_gain: 1.0,
        noise_decay: 190.0,
    })
}

pub(crate) fn jingle_samples() -> Vec<f32> {
    generate_jingle_bell_samples()
}

#[cfg(test)]
mod tests {
    use super::{build_sound_buffers, generate_jingle_bell_samples, AudioEngine, SAMPLE_RATE};
    use crate::settings::{SoundPreset, CLICK_SOUNDS};
    use rodio::Source;

    #[test]
    fn every_sound_round_trips_id_and_index() {
        let ids: Vec<&str> = CLICK_SOUNDS.iter().map(|binding| binding.id).collect();
        assert_eq!(ids, vec!["wood", "click", "bell", "pop", "jingle"]);
        for (index, binding) in CLICK_SOUNDS.iter().enumerate() {
            let preset = SoundPreset::from_index(index).unwrap();
            assert_eq!(preset.as_index(), index, "{}", binding.id);
            assert_eq!(preset.binding().id, binding.id);
            assert_eq!(SoundPreset::from_id(binding.id), Some(preset));
        }
        assert_eq!(SoundPreset::from_id("unknown"), None);
        assert_eq!(SoundPreset::from_index(9), None);
    }

    #[test]
    fn one_sample_buffer_per_sound() {
        let buffers = build_sound_buffers();
        assert_eq!(buffers.len(), CLICK_SOUNDS.len());
        for (index, binding) in CLICK_SOUNDS.iter().enumerate() {
            let expected = (binding.samples)();
            assert!(!expected.is_empty(), "{} has no samples", binding.id);
            assert_eq!(buffers[index].channels().get(), 1);
            assert_eq!(buffers[index].sample_rate().get(), SAMPLE_RATE);
            let actual: Vec<f32> = buffers[index].clone().collect();
            assert_eq!(actual, expected, "{}", binding.id);
        }
    }

    #[test]
    fn jingle_bell_has_two_strikes() {
        let pcm = generate_jingle_bell_samples();
        assert!(pcm.len() > 10000);
        let first = pcm[..1323].iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        let second = pcm[3307..4630]
            .iter()
            .map(|s| s.abs())
            .fold(0.0f32, f32::max);
        assert!(first > 3000.0 / 32768.0, "first strike too quiet: {first}");
        assert!(
            second > 2000.0 / 32768.0,
            "second strike too quiet: {second}"
        );
    }

    #[test]
    #[ignore = "opens OS audio output stream"]
    fn play_tap_accepts_every_preset() {
        let engine = AudioEngine::new();
        for preset in CLICK_SOUNDS
            .iter()
            .map(|binding| SoundPreset::from_id(binding.id).unwrap())
        {
            engine.play_tap(4.0, preset, 50);
        }
    }
}
