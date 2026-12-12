async function (cases) {
  const results = [];
  for (const item of cases) {
    const {format, width, height, layout, visibleRect, matrix, fullRange, planes} = item;
    const frame = new VideoFrame(Uint8Array.from(planes), {
      format, codedWidth: width, codedHeight: height, layout, visibleRect, timestamp: 0,
      colorSpace: {primaries: 'bt709', transfer: 'iec61966-2-1', matrix, fullRange},
    });
    try {
      const outputs = {name: item.name};
      const options = {format: 'RGBA', colorSpace: 'srgb'};
      const copy = new Uint8Array(frame.allocationSize(options));
      await frame.copyTo(copy, options);
      outputs.copy = Array.from(copy);
      const canvas = new OffscreenCanvas(visibleRect.width, visibleRect.height);
      const ctx = canvas.getContext('2d', {willReadFrequently: true});
      ctx.imageSmoothingEnabled = false;
      ctx.drawImage(frame, 0, 0);
      outputs.canvas = Array.from(ctx.getImageData(0, 0, canvas.width, canvas.height).data);
      const scaled = new OffscreenCanvas(canvas.width * 2, canvas.height * 2);
      const scaledCtx = scaled.getContext('2d', {willReadFrequently: true});
      scaledCtx.imageSmoothingEnabled = false;
      scaledCtx.drawImage(frame, 0, 0, scaled.width, scaled.height);
      outputs.scaled = Array.from(scaledCtx.getImageData(0, 0, scaled.width, scaled.height).data);
      results.push(outputs);
    } finally {
      frame.close();
    }
  }
  return results;
}
