import { describe, expect, it, vi } from "vitest";
import {
  Compositor,
  encodeCanvas,
  exportOptions,
  paintAnnotation,
} from "./canvas";
import { createProject } from "./model";

it("composites the background, shadow, and border outside the original pixels", () => {
  type Draw = { kind: string; args: unknown[] };
  const output: Draw[] = [];
  const ctx = {
    fillStyle: "",
    shadowColor: "transparent",
    shadowBlur: 0,
    shadowOffsetY: 0,
    fillRect(...args: number[]) {
      output.push({ kind: "fill", args: [this.fillStyle, ...args] });
    },
    drawImage(image: unknown, x: number, y: number) {
      output.push({
        kind: "draw",
        args: [image, x, y, this.shadowBlur, this.shadowOffsetY],
      });
    },
  };
  const surfaces: { width: number; height: number }[] = [];
  vi.stubGlobal("document", {
    createElement() {
      const canvas = { width: 0, height: 0, getContext: () => ({ ...ctx }) };
      surfaces.push(canvas);
      return canvas;
    },
  });
  try {
    const source = { naturalWidth: 120, naturalHeight: 80 } as HTMLImageElement;
    const compositor = new Compositor(source);
    const project = createProject({ width: 120, height: 80 });
    const framing = {
      padding: 10,
      borderWidth: 2,
      borderColor: "#ffffff",
      background: "#203040",
      shadow: 4,
    };
    const rendered = compositor.render(project.operations, framing);
    expect(rendered).toMatchObject({ width: 160, height: 120 });
    expect(output).toEqual([
      { kind: "draw", args: [source, 0, 0, 0, 0] },
      { kind: "fill", args: ["#ffffff", 0, 0, 124, 2] },
      { kind: "fill", args: ["#ffffff", 0, 82, 124, 2] },
      { kind: "fill", args: ["#ffffff", 0, 2, 2, 80] },
      { kind: "fill", args: ["#ffffff", 122, 2, 2, 80] },
      { kind: "draw", args: [surfaces[0], 2, 2, 0, 0] },
      { kind: "fill", args: ["#203040", 0, 0, 160, 120] },
      { kind: "draw", args: [surfaces[1], 18, 18, 4, 2] },
    ]);
    expect(compositor.render(project.operations)).toBe(surfaces[0]);
    expect(surfaces[0]).toMatchObject({ width: 120, height: 80 });
  } finally {
    vi.unstubAllGlobals();
  }
});

function drawingContext() {
  const ctx = {
    canvas: { width: 120, height: 80 },
    globalAlpha: 1,
    globalCompositeOperation: "source-over",
    lineCap: "butt",
    lineWidth: 1,
    save: vi.fn(),
    restore: vi.fn(),
    beginPath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    stroke: vi.fn(),
    roundRect: vi.fn(),
    arc: vi.fn(),
    ellipse: vi.fn(),
    clip: vi.fn(),
    drawImage: vi.fn(),
    fill: vi.fn(),
    fillRect: vi.fn(),
    fillText: vi.fn(),
  };
  return { ctx, draw: ctx as unknown as CanvasRenderingContext2D };
}

describe("new annotation rendering", () => {
  it("draws a single line segment with the configured width", () => {
    const { ctx, draw } = drawingContext();
    paintAnnotation(draw, {
      kind: "line",
      from: { x: 8, y: 9 },
      to: { x: 2, y: 9 },
      color: "#112233",
      size: 2,
    });
    expect(ctx.moveTo).toHaveBeenCalledWith(8, 9);
    expect(ctx.lineTo.mock.calls).toEqual([[2, 9]]);
    expect(ctx.lineWidth).toBe(2);
    expect(ctx.stroke).toHaveBeenCalledOnce();
  });

  it("draws a rounded outline for a backwards drag", () => {
    const { ctx, draw } = drawingContext();
    paintAnnotation(draw, {
      kind: "roundedRectangle",
      from: { x: 80, y: 48 },
      to: { x: 12, y: 16 },
      color: "#112233",
      size: 5,
    });
    expect(ctx.roundRect).toHaveBeenCalledWith(12, 16, 68, 32, 8);
    expect(ctx.stroke).toHaveBeenCalledOnce();
  });

  it("leaves a solid round dot when the marker is clicked", () => {
    const { ctx, draw } = drawingContext();
    paintAnnotation(draw, {
      kind: "marker",
      points: [{ x: 10, y: 20 }],
      color: "#112233",
      size: 16,
    });
    expect(ctx.arc).toHaveBeenCalledWith(10, 20, 8, 0, 2 * Math.PI);
    expect(ctx.globalAlpha).toBe(1);
    expect(ctx.fill).toHaveBeenCalledOnce();
  });

  it("paints a highlighter path as one translucent stroke with flat ends", () => {
    const { ctx, draw } = drawingContext();
    paintAnnotation(draw, {
      kind: "highlighter",
      points: [
        { x: 10, y: 20 },
        { x: 15, y: 20 },
        { x: 20, y: 21 },
      ],
      color: "#ffe44d",
      size: 20,
      opacity: 0.35,
    });
    expect(ctx.globalAlpha).toBe(0.35);
    expect(ctx.lineCap).toBe("butt");
    expect(ctx.lineTo.mock.calls).toEqual([
      [15, 20],
      [20, 21],
    ]);
    expect(ctx.stroke).toHaveBeenCalledOnce();
    expect(ctx.restore).toHaveBeenCalledOnce();
  });

  it("draws a sticker centered on its anchor", () => {
    const { ctx, draw } = drawingContext();
    paintAnnotation(draw, {
      kind: "sticker",
      at: { x: 12, y: 20 },
      symbol: "thumbsUp",
      size: 36,
    });
    expect(ctx.fillText).toHaveBeenCalledWith("👍", 12, 20);
    expect(draw.textAlign).toBe("center");
    expect(draw.textBaseline).toBe("middle");
  });

  it("clips the magnified image to a lens and samples the center at the requested zoom", () => {
    const { ctx, draw } = drawingContext();
    paintAnnotation(draw, {
      kind: "magnifier",
      rect: { x: 12, y: 16, width: 40, height: 32 },
      zoom: 2,
    });
    expect(ctx.ellipse).toHaveBeenCalledWith(32, 32, 20, 16, 0, 0, 2 * Math.PI);
    expect(ctx.clip).toHaveBeenCalledBefore(ctx.drawImage);
    expect(ctx.drawImage).toHaveBeenCalledWith(
      ctx.canvas,
      22,
      24,
      20,
      16,
      12,
      16,
      40,
      32,
    );
    expect(ctx.stroke).toHaveBeenCalled();
  });
});

describe("editor export", () => {
  it("accepts display names and MIME types for the three formats", () => {
    expect(exportOptions("PNG", 0.4)).toEqual({
      type: "image/png",
      quality: undefined,
    });
    expect(exportOptions("image/jpeg", 0.7)).toEqual({
      type: "image/jpeg",
      quality: 0.7,
    });
    expect(exportOptions("WebP", 90)).toEqual({
      type: "image/webp",
      quality: 0.9,
    });
  });

  it("rejects silent PNG fallback when the requested encoder is unavailable", async () => {
    const canvas = {
      toBlob: (callback: BlobCallback) =>
        callback(new Blob([], { type: "image/png" })),
    };
    await expect(encodeCanvas(canvas, "webp")).rejects.toThrow();
  });
});
