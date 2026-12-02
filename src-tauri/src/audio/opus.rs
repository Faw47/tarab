use opus_pure::OpusMSDecoder;
use symphonia::core::audio::{AsAudioBufferRef, AudioBuffer, AudioBufferRef, Signal, SignalSpec};
use symphonia::core::codecs::{
    CodecDescriptor, CodecParameters, Decoder, DecoderOptions, FinalizeResult, CODEC_TYPE_OPUS,
};
use symphonia::core::errors::{Error, Result};
use symphonia::core::formats::Packet;
use symphonia::core::support_codec;

const SAMPLE_RATE: u32 = 48_000;
const MAX_PACKET_FRAMES: usize = 5_760; // 120 ms at 48 kHz.

fn header(params: &CodecParameters) -> Option<&[u8]> {
    params.extra_data.as_deref().filter(|bytes| {
        params.codec == CODEC_TYPE_OPUS
            && bytes.len() >= 19
            && bytes.starts_with(b"OpusHead")
            && (1..=15).contains(&bytes[8])
    })
}

pub(super) fn pre_skip(params: &CodecParameters) -> Option<u64> {
    let bytes = header(params)?;
    Some(u64::from(u16::from_le_bytes([bytes[10], bytes[11]])))
}

pub(super) struct OggOpusDecoder {
    params: CodecParameters,
    decoder: OpusMSDecoder,
    pcm: Vec<f32>,
    output: AudioBuffer<f32>,
    gain: f32,
    channel_order: &'static [usize],
    audible_start: u64,
    audible_end: Option<u64>,
    next_ts: Option<u64>,
}

impl Decoder for OggOpusDecoder {
    fn try_new(params: &CodecParameters, _: &DecoderOptions) -> Result<Self> {
        let bytes = header(params).ok_or(Error::Unsupported("Opus: missing Ogg Opus header"))?;
        let channel_mask = params
            .channels
            .ok_or(Error::Unsupported("Opus: missing channels"))?;
        let channels = channel_mask.count();
        if channels != usize::from(bytes[9]) || params.sample_rate != Some(SAMPLE_RATE) {
            return Err(Error::Unsupported(
                "Opus: invalid channel count or sample rate",
            ));
        }

        let family = bytes[18];
        let decoder = OpusMSDecoder::new(SAMPLE_RATE as i32, channels, family)
            .map_err(|_| Error::Unsupported("Opus: unsupported channel layout"))?;
        if family == 1 {
            let layout = decoder.layout();
            if bytes.get(19).copied().map(usize::from) != Some(layout.nb_streams)
                || bytes.get(20).copied().map(usize::from) != Some(layout.nb_coupled_streams)
                || bytes.get(21..21 + channels) != Some(layout.mapping.as_slice())
            {
                return Err(Error::Unsupported("Opus: nonstandard channel layout"));
            }
        }
        let gain_db = f32::from(i16::from_le_bytes([bytes[16], bytes[17]])) / 256.0;
        let start = params.start_ts;
        let delay = u64::from(u16::from_le_bytes([bytes[10], bytes[11]]));

        Ok(Self {
            params: params.clone(),
            decoder,
            pcm: vec![0.0; MAX_PACKET_FRAMES * channels],
            output: AudioBuffer::new(
                MAX_PACKET_FRAMES as u64,
                SignalSpec::new(SAMPLE_RATE, channel_mask),
            ),
            gain: 10.0_f32.powf(gain_db / 20.0),
            channel_order: channel_order(channels)?,
            audible_start: start.saturating_add(delay),
            audible_end: params.n_frames.map(|frames| start.saturating_add(frames)),
            next_ts: Some(start),
        })
    }

    fn supported_codecs() -> &'static [CodecDescriptor] {
        &[support_codec!(CODEC_TYPE_OPUS, "opus", "Opus")]
    }

    fn reset(&mut self) {
        let _ = self.decoder.reset_state();
        self.output.clear();
        self.next_ts = None;
    }

    fn codec_params(&self) -> &CodecParameters {
        &self.params
    }

    fn decode(&mut self, packet: &Packet) -> Result<AudioBufferRef<'_>> {
        self.output.clear();
        let start = self.next_ts.unwrap_or_else(|| packet.ts());
        let decoded = self
            .decoder
            .decode(&packet.data, MAX_PACKET_FRAMES, &mut self.pcm);
        let decoded = match decoded {
            Ok(frames) => frames,
            Err(_) => {
                self.next_ts = Some(start.saturating_add(packet.block_dur()));
                return Err(Error::DecodeError("Opus: invalid audio packet"));
            }
        };
        let ends_at = start.saturating_add(decoded as u64);
        self.next_ts = Some(ends_at);

        // The Ogg frame count includes OpusHead's pre-skip and ends at the last granule.
        // Symphonia 0.5 can assign a false start trim when the first audio page is also the last.
        let first = self.audible_start.saturating_sub(start).min(decoded as u64) as usize;
        let end = self.audible_end.unwrap_or(ends_at).min(ends_at);
        let last = end.saturating_sub(start) as usize;
        let frames = last.saturating_sub(first);
        self.output.render_reserved(Some(frames));
        let channels = self.channel_order.len();
        let pcm = &self.pcm[(first * channels)..];
        for (channel, &source_channel) in self.channel_order.iter().enumerate() {
            for (dst, src) in self
                .output
                .chan_mut(channel)
                .iter_mut()
                .zip(pcm.iter().skip(source_channel).step_by(channels))
            {
                *dst = *src * self.gain;
            }
        }
        Ok(self.output.as_audio_buffer_ref())
    }

    fn finalize(&mut self) -> FinalizeResult {
        FinalizeResult::default()
    }

    fn last_decoded(&self) -> AudioBufferRef<'_> {
        self.output.as_audio_buffer_ref()
    }
}

fn channel_order(channels: usize) -> Result<&'static [usize]> {
    // Opus mapping family 1 uses Vorbis order. Symphonia orders channels by its bitmask.
    let order: &[usize] = match channels {
        1 => &[0],
        2 => &[0, 1],
        3 => &[0, 2, 1],
        4 => &[0, 1, 2, 3],
        5 => &[0, 2, 1, 3, 4],
        6 => &[0, 2, 1, 5, 3, 4],
        7 => &[0, 2, 1, 6, 5, 3, 4],
        8 => &[0, 2, 1, 7, 5, 6, 3, 4],
        _ => {
            return Err(Error::Unsupported(
                "Opus: unsupported multistream channel count",
            ))
        }
    };
    Ok(order)
}
