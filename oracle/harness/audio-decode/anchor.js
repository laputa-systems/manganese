async function decodeFixtures(fixtures) {
    const results = {};
    for (const [name, fixture] of Object.entries(fixtures.decode)) {
        const data = Uint8Array.from(atob(fixture.data), character => character.charCodeAt(0));
        const context = new OfflineAudioContext(1, 1, fixture.rate);
        const pcm = await context.decodeAudioData(data.buffer);
        const channels = Array.from({length: pcm.numberOfChannels}, (_, channel) => pcm.getChannelData(channel));
        const bytes = new DataView(new ArrayBuffer(pcm.length * channels.length * 4));
        let offset = 0;
        for (let frame = 0; frame < pcm.length; frame++) {
            for (const channel of channels) {
                bytes.setFloat32(offset, channel[frame]);
                offset += 4;
            }
        }
        const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes.buffer));
        results[name] = {
            channels: pcm.numberOfChannels,
            frames: pcm.length,
            rate: pcm.sampleRate,
            sha256: Array.from(digest, byte => byte.toString(16).padStart(2, '0')).join(''),
        };
    }
    for (const [name, fixture] of Object.entries(fixtures.encode)) {
        const bytes = Uint8Array.from(atob(fixture.data), character => character.charCodeAt(0));
        const data = new DataView(bytes.buffer);
        const frameSize = 960 * fixture.channels;
        const packets = [];
        const encoder = new AudioEncoder({
            output(chunk) {
                const packet = new Uint8Array(chunk.byteLength);
                chunk.copyTo(packet);
                packets.push(btoa(String.fromCharCode(...packet)));
            },
            error(error) {
                throw error;
            },
        });
        try {
            encoder.configure({
                codec: 'opus',
                sampleRate: 48000,
                numberOfChannels: fixture.channels,
                bitrate: fixture.bitrate,
                bitrateMode: 'variable',
                opus: {complexity: 10, frameDuration: 20000},
            });
            for (let offset = 0; offset < data.byteLength; offset += 4 * frameSize) {
                const samples = Float32Array.from({length: frameSize}, (_, index) => data.getFloat32(offset + index * 4));
                const audio = new AudioData({
                    data: samples, format: 'f32', sampleRate: 48000, numberOfFrames: 960,
                    numberOfChannels: fixture.channels, timestamp: offset / (4 * frameSize) * 20000,
                });
                try {
                    encoder.encode(audio);
                } finally {
                    audio.close();
                }
            }
            await encoder.flush();
            results[name] = packets;
        } finally {
            if (encoder.state !== 'closed') {
                encoder.close();
            }
        }
    }
    return results;
}
