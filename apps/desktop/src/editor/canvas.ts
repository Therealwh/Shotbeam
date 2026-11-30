import {
  STICKERS,
  frameLayout,
  isTransform,
  transformImage,
  type Annotation,
  type EditorOperation,
  type Framing,
  type ImageRect,
  type Size,
} from "./model";

export type EditorFormat =
  | "png"
  | "jpeg"
  | "webp"
  | "PNG"
  | "JPEG"
  | "WebP"
  | "WEBP"
  | "image/png"
  | "image/jpeg"
  | "image/webp";

export function exportOptions(format: EditorFormat = "png", quality?: number) {
  const name = format.toLowerCase().replace(/^image\//, "");
  return {
    type: `image/${name}`,
    quality:
      name === "png" || quality === undefined || !Number.isFinite(quality)
        ? undefined
        : Math.max(0, Math.min(1, quality > 1 ? quality / 100 : quality)),
  };
}

export function encodeCanvas(
  canvas: Pick<HTMLCanvasElement, "toBlob">,
  format?: EditorFormat,
  quality?: number,
): Promise<Blob> {
  const options = exportOptions(format, quality);
  return new Promise((resolve, reject) => {
    canvas.toBlob(
      (blob) => {
        if (blob?.type === options.type) resolve(blob);
        else reject(new Error(`Could not encode ${options.type}`));
      },
      options.type,
      options.quality,
    );
  });
}

function surface({ width, height }: Size) {
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  return canvas;
}

function context(canvas: HTMLCanvasElement) {
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("Canvas is unavailable");
  return ctx;
}

function applyEffect(
  ctx: CanvasRenderingContext2D,
  rect: ImageRect,
  strength: number,
  blur: boolean,
) {
  const { x, y, width, height } = rect;
  if (blur && "filter" in ctx) {
    // Include neighboring pixels in the filter, then replace only the selection.
    const sample = surface(rect);
    const sampleCtx = context(sample);
    sampleCtx.filter = `blur(${strength}px)`;
    sampleCtx.drawImage(ctx.canvas, -x, -y);
    ctx.clearRect(x, y, width, height);
    ctx.drawImage(sample, x, y);
    sample.width = 0;
    return;
  }
  const ratio = blur ? Math.max(2, strength / 2) : strength;
  const sample = surface({
    width: Math.max(1, Math.ceil(width / ratio)),
    height: Math.max(1, Math.ceil(height / ratio)),
  });
  const sampleCtx = context(sample);
  sampleCtx.imageSmoothingQuality = "high";
  sampleCtx.drawImage(
    ctx.canvas,
    x,
    y,
    width,
    height,
    0,
    0,
    sample.width,
    sample.height,
  );
  ctx.save();
  ctx.clearRect(x, y, width, height);
  ctx.imageSmoothingEnabled = blur;
  ctx.drawImage(sample, 0, 0, sample.width, sample.height, x, y, width, height);
  ctx.restore();
  sample.width = 0;
}

function paintMagnifier(
  ctx: CanvasRenderingContext2D,
  { x, y, width, height }: ImageRect,
  zoom: number,
) {
  const cx = x + width / 2;
  const cy = y + height / 2;
  const sampleWidth = width / zoom;
  const sampleHeight = height / zoom;
  ctx.beginPath();
  ctx.ellipse(cx, cy, width / 2, height / 2, 0, 0, 2 * Math.PI);
  ctx.save();
  ctx.clip();
  // Canvas takes a snapshot for self-draws. Replace the lens pixels, including alpha.
  ctx.globalCompositeOperation = "copy";
  ctx.drawImage(
    ctx.canvas,
    cx - sampleWidth / 2,
    cy - sampleHeight / 2,
    sampleWidth,
    sampleHeight,
    x,
    y,
    width,
    height,
  );
  ctx.restore();

  ctx.save();
  const rim = Math.min(3, Math.min(width, height) / 8);
  ctx.strokeStyle = "#111827";
  ctx.lineWidth = rim * 2;
  ctx.stroke();
  ctx.strokeStyle = "#ffffff";
  ctx.lineWidth = rim;
  ctx.stroke();
  ctx.restore();
}

export function paintAnnotation(
  ctx: CanvasRenderingContext2D,
  annotation: Annotation,
) {
  if (annotation.kind === "blur" || annotation.kind === "pixelate") {
    applyEffect(
      ctx,
      annotation.rect,
      annotation.strength,
      annotation.kind === "blur",
    );
    return;
  }
  if (annotation.kind === "magnifier") {
    paintMagnifier(ctx, annotation.rect, annotation.zoom);
    return;
  }
  if (annotation.kind === "sticker") {
    ctx.save();
    ctx.font = `${annotation.size}px 'Segoe UI Emoji', 'Apple Color Emoji', 'Noto Color Emoji', sans-serif`;
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.fillText(STICKERS[annotation.symbol], annotation.at.x, annotation.at.y);
    ctx.restore();
    return;
  }
  if (!("color" in annotation)) return;
  ctx.save();
  ctx.strokeStyle = annotation.color;
  ctx.fillStyle = annotation.color;
  ctx.lineWidth = annotation.size;
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  ctx.beginPath();
  switch (annotation.kind) {
    case "arrow": {
      const { from, to, size } = annotation;
      const dx = to.x - from.x;
      const dy = to.y - from.y;
      const length = Math.hypot(dx, dy);
      if (!length) break;
      const head = Math.min(length * 0.5, Math.max(10, size * 3));
      const angle = Math.atan2(dy, dx);
      ctx.moveTo(from.x, from.y);
      ctx.lineTo(to.x, to.y);
      for (const offset of [-Math.PI / 6, Math.PI / 6]) {
        ctx.moveTo(to.x, to.y);
        ctx.lineTo(
          to.x - head * Math.cos(angle + offset),
          to.y - head * Math.sin(angle + offset),
        );
      }
      ctx.stroke();
      break;
    }
    case "line": {
      const { from, to } = annotation;
      ctx.moveTo(from.x, from.y);
      ctx.lineTo(to.x, to.y);
      ctx.stroke();
      break;
    }
    case "rectangle": {
      const { from, to } = annotation;
      ctx.strokeRect(from.x, from.y, to.x - from.x, to.y - from.y);
      break;
    }
    case "roundedRectangle": {
      const { from, to } = annotation;
      const width = Math.abs(to.x - from.x);
      const height = Math.abs(to.y - from.y);
      ctx.roundRect(
        Math.min(from.x, to.x),
        Math.min(from.y, to.y),
        width,
        height,
        Math.min(24, width / 4, height / 4),
      );
      ctx.stroke();
      break;
    }
    case "ellipse": {
      const { from, to } = annotation;
      const rx = Math.abs(to.x - from.x) / 2;
      const ry = Math.abs(to.y - from.y) / 2;
      if (rx && ry) {
        ctx.ellipse(
          (from.x + to.x) / 2,
          (from.y + to.y) / 2,
          rx,
          ry,
          0,
          0,
          2 * Math.PI,
        );
        ctx.stroke();
      }
      break;
    }
    case "freehand":
    case "marker":
    case "highlighter": {
      const { points, size } = annotation;
      const [first] = points;
      if (annotation.kind === "highlighter") {
        ctx.globalAlpha = annotation.opacity;
        ctx.lineCap = "butt";
      }
      if (points.length === 1) {
        if (annotation.kind === "highlighter") {
          ctx.fillRect(first.x - size / 4, first.y - size / 2, size / 2, size);
        } else {
          ctx.arc(first.x, first.y, size / 2, 0, 2 * Math.PI);
          ctx.fill();
        }
        break;
      }
      ctx.moveTo(first.x, first.y);
      for (let index = 1; index < points.length; index++) {
        const { x, y } = points[index];
        ctx.lineTo(x, y);
      }
      ctx.stroke();
      break;
    }
    case "text": {
      const font =
        annotation.font === "serif"
          ? "Georgia, serif"
          : annotation.font === "monospace"
            ? "Consolas, monospace"
            : "'Segoe UI', sans-serif";
      ctx.font = `600 ${annotation.size}px ${font}`;
      ctx.textBaseline = "top";
      annotation.text.split("\n").forEach((line, index) => {
        ctx.fillText(
          line,
          annotation.at.x,
          annotation.at.y + index * annotation.size * 1.2,
        );
      });
      break;
    }
    case "step": {
      const { at, number, size } = annotation;
      ctx.arc(at.x, at.y, size / 2, 0, 2 * Math.PI);
      ctx.fill();
      ctx.lineWidth = Math.max(1, size / 20);
      ctx.strokeStyle = "#ffffff";
      ctx.stroke();
      ctx.font = `700 ${Math.max(1, size * 0.56)}px 'Segoe UI', sans-serif`;
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillStyle = "#ffffff";
      ctx.fillText(String(number), at.x, at.y, size * 0.7);
      break;
    }
  }
  ctx.restore();
}

function paintFraming(image: HTMLCanvasElement, framing: Framing) {
  const { size, image: rect } = frameLayout(image, framing);
  const { borderWidth: border, borderColor, background, shadow } = framing;
  let layer = image;
  if (border) {
    layer = surface({
      width: image.width + 2 * border,
      height: image.height + 2 * border,
    });
    const ctx = context(layer);
    ctx.fillStyle = borderColor;
    ctx.fillRect(0, 0, layer.width, border);
    ctx.fillRect(0, layer.height - border, layer.width, border);
    ctx.fillRect(0, border, border, image.height);
    ctx.fillRect(layer.width - border, border, border, image.height);
    ctx.drawImage(image, border, border);
  }
  const output = surface(size);
  const ctx = context(output);
  if (background !== "transparent") {
    ctx.fillStyle = background;
    ctx.fillRect(0, 0, size.width, size.height);
  }
  if (shadow) {
    ctx.shadowColor = "rgba(0, 0, 0, 0.55)";
    ctx.shadowBlur = shadow;
    ctx.shadowOffsetY = Math.round(shadow / 2);
  }
  ctx.drawImage(layer, rect.x - border, rect.y - border);
  if (layer !== image) layer.width = 0;
  return output;
}

/** Reuses the committed image for append-only edits. Undo replays from the original. */
export class Compositor {
  private current: HTMLCanvasElement;
  private operations: readonly EditorOperation[] = [];
  private output?: {
    canvas: HTMLCanvasElement;
    framing?: Framing;
    draft?: Annotation;
  };
  private readonly source: HTMLImageElement;

  constructor(source: HTMLImageElement) {
    this.source = source;
    this.current = this.original();
  }

  private original() {
    const canvas = surface({
      width: this.source.naturalWidth,
      height: this.source.naturalHeight,
    });
    context(canvas).drawImage(this.source, 0, 0);
    return canvas;
  }

  render(
    operations: readonly EditorOperation[],
    framing?: Framing,
    draft?: Annotation,
  ) {
    const previous = this.output;
    if (
      previous &&
      this.operations === operations &&
      previous.framing === framing &&
      previous.draft === draft
    ) {
      return previous.canvas;
    }
    if (this.output && this.output.canvas !== this.current)
      this.output.canvas.width = 0;
    this.output = undefined;
    if (
      this.operations.length > operations.length ||
      !this.operations.every((entry, index) => entry === operations[index])
    ) {
      this.current.width = 0;
      this.current = this.original();
      this.operations = [];
    }
    for (
      let index = this.operations.length;
      index < operations.length;
      index++
    ) {
      const operation = operations[index];
      if (isTransform(operation)) {
        const { size, matrix } = transformImage(this.current, operation);
        const next = surface(size);
        const ctx = context(next);
        ctx.imageSmoothingQuality = "high";
        ctx.setTransform(...matrix);
        ctx.drawImage(this.current, 0, 0);
        this.current.width = 0;
        this.current = next;
      } else {
        paintAnnotation(context(this.current), operation);
      }
    }
    this.operations = operations;
    let canvas = this.current;
    if (draft) {
      canvas = surface(this.current);
      const ctx = context(canvas);
      ctx.drawImage(this.current, 0, 0);
      paintAnnotation(ctx, draft);
    }
    if (framing) {
      const framed = paintFraming(canvas, framing);
      if (draft) canvas.width = 0;
      canvas = framed;
    }
    this.output = { canvas, framing, draft };
    return canvas;
  }
}

export function showPreview(
  canvas: HTMLCanvasElement,
  image: HTMLCanvasElement,
) {
  if (canvas.width !== image.width) canvas.width = image.width;
  if (canvas.height !== image.height) canvas.height = image.height;
  const ctx = context(canvas);
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  ctx.drawImage(image, 0, 0);
}
