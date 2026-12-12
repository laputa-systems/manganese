use std::io::{self, Read, Write};

use audio_dsp::{self, ChannelInterpretation, Gain, IirFilter, RealFft, SincResampler};

const MAX_RECORD: usize = 1 << 20;
const MAX_FRAMES: usize = 8192;

struct Record<'a>(&'a [u8]);

impl Record<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (bytes, tail) = self.0.split_at_checked(N)?;
        self.0 = tail;
        bytes.try_into().ok()
    }

    fn byte(&mut self) -> Option<usize> {
        Some(usize::from(self.take::<1>()?[0]))
    }

    fn word(&mut self) -> Option<usize> {
        Some(usize::from(u16::from_be_bytes(self.take()?)))
    }

    fn single(&mut self) -> Option<f32> {
        let value = f32::from_be_bytes(self.take()?);
        value.is_finite().then_some(value)
    }

    fn double(&mut self) -> Option<f64> {
        let value = f64::from_be_bytes(self.take()?);
        value.is_finite().then_some(value)
    }

    fn samples(&mut self, count: usize) -> Option<Vec<f32>> {
        (0..count).map(|_| self.single()).collect()
    }
}

fn render(bytes: &[u8]) -> Option<Vec<f32>> {
    let mut record = Record(bytes);
    let op = record.byte()?;
    let frames = record.word()?;
    if !(1..=MAX_FRAMES).contains(&frames) {
        return None;
    }
    let mut output = vec![0.0; frames];
    match op {
        0 | 1 => {
            let samples = record.samples(frames)?;
            if op == 0 {
                audio_dsp::apply_gain(&samples, &mut output, Gain::Constant(record.single()?)).ok()?;
            } else {
                let gain = record.samples(frames)?;
                audio_dsp::apply_gain(&samples, &mut output, Gain::PerFrame(&gain)).ok()?;
            }
        }
        2 => {
            let sources = record.byte()?;
            let destinations = record.byte()?;
            if !(1..=32).contains(&sources) || !(1..=32).contains(&destinations) {
                return None;
            }
            let interpretation = match record.byte()? {
                0 => ChannelInterpretation::Speakers,
                1 => ChannelInterpretation::Discrete,
                _ => return None,
            };
            let input = record.samples(sources * frames)?;
            output.resize(destinations * frames, 0.0);
            let input: Vec<_> = input.chunks_exact(frames).collect();
            let mut destinations: Vec<_> = output.chunks_exact_mut(frames).collect();
            audio_dsp::mix_channels(&input, &mut destinations, interpretation).ok()?;
        }
        3 => {
            let chunk = record.word()?;
            let feedforward = record.byte()?;
            let feedback = record.byte()?;
            if !(1..=frames).contains(&chunk) || !(1..=20).contains(&feedforward)
                || !(1..=20).contains(&feedback)
            {
                return None;
            }
            let feedforward = (0..feedforward).map(|_| record.double()).collect::<Option<Vec<_>>>()?;
            let feedback = (0..feedback).map(|_| record.double()).collect::<Option<Vec<_>>>()?;
            let samples = record.samples(frames)?;
            let mut filter = IirFilter::new(&feedforward, &feedback).ok()?;
            for (source, dst) in samples.chunks(chunk).zip(output.chunks_mut(chunk)) {
                filter.process(source, dst).ok()?;
            }
        }
        4 | 5 => {
            if frames < 2 {
                return None;
            }
            let mut fft = RealFft::new(frames).ok()?;
            let bins = fft.packed_len();
            if op == 4 {
                let samples = record.samples(frames)?;
                output.resize(2 * bins, 0.0);
                let (real, imag) = output.split_at_mut(bins);
                fft.forward(&samples, real, imag).ok()?;
            } else {
                let real = record.samples(bins)?;
                let imag = record.samples(bins)?;
                fft.inverse(&real, &imag, &mut output).ok()?;
            }
        }
        6 => {
            let request = record.word()?;
            let chunk = record.word()?;
            let input_frames = record.word()?;
            let ratio = record.double()?;
            if !(1..=frames).contains(&chunk) || input_frames > MAX_FRAMES {
                return None;
            }
            let input = record.samples(input_frames)?;
            let mut remaining = input.as_slice();
            let mut resampler = SincResampler::new(ratio, request).ok()?;
            for dst in output.chunks_mut(chunk) {
                resampler.process(dst, |buffer| {
                    let length = buffer.len().min(remaining.len());
                    let (copied, zeroed) = buffer.split_at_mut(length);
                    let (part, tail) = remaining.split_at(length);
                    copied.copy_from_slice(part);
                    zeroed.fill(0.0);
                    remaining = tail;
                });
            }
        }
        7 => {
            let input = (0..frames)
                .map(|_| record.take().map(i16::from_be_bytes))
                .collect::<Option<Vec<_>>>()?;
            audio_dsp::pcm16_to_float(&input, &mut output).ok()?;
        }
        _ => return None,
    }
    record.0.is_empty().then_some(output)
}

fn run(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    let mut marker = [0; 4];
    input.read_exact(&mut marker)?;
    if &marker != b"MGB1" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    output.write_all(&marker)?;
    output.flush()?;
    while input.read(&mut marker[..1])? != 0 {
        input.read_exact(&mut marker[1..])?;
        let length = u32::from_be_bytes(marker) as usize;
        if length > MAX_RECORD {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = vec![0; length];
        input.read_exact(&mut bytes)?;
        let reply = match render(&bytes) {
            Some(samples) => {
                let mut reply = Vec::with_capacity(1 + samples.len() * 4);
                reply.push(1);
                reply.extend(samples.into_iter().flat_map(f32::to_be_bytes));
                reply
            }
            None => vec![0],
        };
        output.write_all(&(reply.len() as u32).to_be_bytes())?;
        output.write_all(&reply)?;
        output.flush()?;
    }
    Ok(())
}

fn main() -> io::Result<()> {
    run(io::stdin().lock(), io::stdout().lock())
}
