async ({cases}) => {
  function bits(samples) {
    const bytes = new Uint8Array(samples.length * 4);
    const words = new DataView(bytes.buffer);
    for (let i = 0; i < samples.length; ++i) {
      words.setFloat32(i * 4, samples[i]);
    }
    return btoa(String.fromCharCode(...bytes));
  }

  function wav(samples, rate) {
    const data = new DataView(new ArrayBuffer(44 + 2 * samples.length));
    for (const [offset, name] of [[0, 'RIFF'], [8, 'WAVE'], [12, 'fmt '], [36, 'data']]) {
      for (let i = 0; i < name.length; ++i) {
        data.setUint8(offset + i, name.charCodeAt(i));
      }
    }
    data.setUint32(4, data.byteLength - 8, true);
    data.setUint32(16, 16, true);
    data.setUint16(20, 1, true);
    data.setUint16(22, 1, true);
    data.setUint32(24, rate, true);
    data.setUint32(28, rate * 2, true);
    data.setUint16(32, 2, true);
    data.setUint16(34, 16, true);
    data.setUint32(40, data.byteLength - 44, true);
    samples.forEach((sample, i) => data.setInt16(44 + 2 * i, sample * 32768, true));
    return data.buffer;
  }

  const results = [];
  for (const fixture of cases) {
    const {name, operation, input, destinations = 1} = fixture;
    const frames = input[0].length;
    const context = new OfflineAudioContext(destinations, frames, 48000);
    function source(planes) {
      const buffer = context.createBuffer(planes.length, frames, context.sampleRate);
      planes.forEach((plane, channel) => buffer.copyToChannel(Float32Array.from(plane), channel));
      const node = new AudioBufferSourceNode(context, {buffer});
      node.start();
      return node;
    }

    if (operation === 'sinc' || operation === 'pcm16') {
      const decoded = await context.decodeAudioData(wav(input[0], fixture.rate));
      results.push({name, samples: bits(decoded.getChannelData(0))});
      continue;
    }

    const upstream = source(input);
    let processor;
    switch (operation) {
      case 'gain':
        processor = new GainNode(context, {gain: fixture.value});
        break;
      case 'envelope':
        processor = new GainNode(context, {gain: 0});
        source([fixture.values]).connect(processor.gain);
        break;
      case 'mix':
        processor = new GainNode(context, {
          channelCount: destinations, channelCountMode: 'explicit',
          channelInterpretation: fixture.discrete ? 'discrete' : 'speakers',
        });
        break;
      case 'iir':
        processor = new IIRFilterNode(context, {feedforward: fixture.ff, feedback: fixture.fb});
        break;
      case 'fft':
        processor = new AnalyserNode(context, {fftSize: frames, smoothingTimeConstant: 0});
        break;
      default:
        throw new Error(`unknown operation ${operation}`);
    }
    upstream.connect(processor).connect(context.destination);
    const rendered = await context.startRendering();
    if (operation === 'fft') {
      const spectrum = new Float32Array(processor.frequencyBinCount);
      processor.getFloatFrequencyData(spectrum);
      results.push({name, samples: bits(spectrum)});
    } else {
      const samples = [];
      for (let i = 0; i < rendered.numberOfChannels; ++i) {
        samples.push(...rendered.getChannelData(i));
      }
      results.push({name, samples: bits(samples)});
    }
  }
  return results;
}
