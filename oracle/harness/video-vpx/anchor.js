async function (cases) {
  const results = [];
  for (const {name, codec, packets} of cases) {
    const config = {codec, hardwareAcceleration: 'prefer-software'};
    const support = await VideoDecoder.isConfigSupported(config);
    if (!support.supported) throw new Error(`${name}: unsupported decoder configuration`);
    const pending = [];
    let failure;
    const decoder = new VideoDecoder({
      output(frame) {
        pending.push((async () => {
          try {
            const bytes = new Uint8Array(frame.allocationSize());
            await frame.copyTo(bytes);
            const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
            const sha256 = Array.from(digest, byte => byte.toString(16).padStart(2, '0')).join('');
            return {width: frame.visibleRect.width, height: frame.visibleRect.height,
                    format: frame.format, timestamp: frame.timestamp, sha256};
          } finally {
            frame.close();
          }
        })());
      },
      error(error) { failure = String(error); },
    });
    try {
      decoder.configure(config);
      for (const [index, packet] of packets.entries()) {
        const data = Uint8Array.from(atob(packet), character => character.charCodeAt(0));
        decoder.decode(new EncodedVideoChunk({
          type: index === 0 ? 'key' : 'delta', timestamp: 33333 * index, data,
        }));
      }
      await decoder.flush();
      if (failure) throw new Error(`${name}: ${failure}`);
      results.push({name, frames: await Promise.all(pending)});
    } finally {
      if (decoder.state !== 'closed') decoder.close();
      await Promise.allSettled(pending);
    }
  }
  return results;
}
