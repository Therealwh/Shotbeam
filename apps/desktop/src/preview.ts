export function pngPreview(payload: ArrayBuffer | number[]): Blob {
  const bytes = Array.isArray(payload) ? Uint8Array.from(payload) : payload;
  return new Blob([bytes], { type: "image/png" });
}
