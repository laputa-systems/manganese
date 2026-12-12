async function compare(streams) {
    async function encode({codec, width, height, seed}) {
        const packets = [];
        let failure;
        const encoder = new VideoEncoder({
            output(chunk) {
                const data = new Uint8Array(chunk.byteLength);
                chunk.copyTo(data);
                packets.push(btoa(String.fromCharCode(...data)));
            },
            error(error) { failure = error; },
        });
        try {
            encoder.configure({codec, width, height, bitrate: 250000, framerate: 30,
                hardwareAcceleration: 'prefer-software', latencyMode: 'realtime',
                avc: {format: 'annexb'}});
            for (let i = 0; i < 3; i++) {
                const data = Uint8Array.from({length: width * height * 3 / 2},
                    (_, n) => ((n % width + seed * 17 + i * 3) ^ (n / width * (seed + 1))) & 255);
                const frame = new VideoFrame(data, {format: 'I420', codedWidth: width,
                    codedHeight: height, timestamp: i * 33333});
                encoder.encode(frame, {keyFrame: i === 0});
                frame.close();
            }
            await encoder.flush();
            if (failure) throw failure;
            return packets;
        } finally {
            if (encoder.state !== 'closed') encoder.close();
        }
    }
    async function observe(frame) {
        try {
            const width = frame.visibleRect.width;
            const height = frame.visibleRect.height;
            const format = frame.format;
            const bytes = new Uint8Array(frame.allocationSize());
            const layout = await frame.copyTo(bytes);
            const highDepth = format.includes('P10') || format.includes('P12');
            const chromaWidth = format.startsWith('I444') ? width : Math.ceil(width / 2);
            const chromaHeight = format.startsWith('I420') ? Math.ceil(height / 2) : height;
            if (layout.length !== 3)
                throw new Error(`unexpected ${format} plane count ${layout.length}`);
            const packed = new Uint8Array((width * height + 2 * chromaWidth * chromaHeight) * (highDepth ? 2 : 1));
            let offset = 0;
            for (const [index, plane] of layout.entries()) {
                const rowBytes = (index ? chromaWidth : width) * (highDepth ? 2 : 1);
                for (let row = 0; row < (index ? chromaHeight : height); row++) {
                    const start = plane.offset + row * plane.stride;
                    packed.set(bytes.subarray(start, start + rowBytes), offset);
                    offset += rowBytes;
                }
            }
            const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', packed));
            return {
                timestamp: frame.timestamp, width, height, format,
                sha256: Array.from(digest, byte => byte.toString(16).padStart(2, '0')).join(''),
            };
        } finally {
            frame.close();
        }
    }

    const result = [];
    for (const stream of streams) {
        if (!stream.packets) { result.push(await encode(stream)); continue; }
        const config = {codec: stream.codec, hardwareAcceleration: 'prefer-software', optimizeForLatency: true};
        if (!(await VideoDecoder.isConfigSupported(config)).supported)
            throw new Error(`${stream.name}: unsupported ${stream.codec}`);
        const pending = [];
        let error;
        const decoder = new VideoDecoder({
            output(frame) {
                pending.push(observe(frame).catch(failure => { error ??= failure; }));
            },
            error(failure) { error ??= failure; },
        });
        try {
            decoder.configure(config);
            for (const [index, packet] of stream.packets.entries()) {
                decoder.decode(new EncodedVideoChunk({
                    type: index === 0 ? 'key' : 'delta',
                    timestamp: index,
                    data: Uint8Array.from(atob(packet), char => char.charCodeAt(0)),
                }));
            }
            await decoder.flush();
            const observations = await Promise.all(pending);
            if (error)
                throw error;
            result.push(observations);
        } catch (failure) {
            throw new Error(`${stream.name}: ${failure.message}`, {cause: failure});
        } finally {
            if (decoder.state !== 'closed')
                decoder.close();
            await Promise.all(pending);
        }
    }
    return result;
}
