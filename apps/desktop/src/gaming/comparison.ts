export type ComparisonMode = "side-by-side" | "overlay" | "slider";

type ImageSize = { width: number; height: number };
type Placement = ImageSize & { x: number; y: number };

export const comparisonMatte = "#101118";

export function planComparison(
  left: ImageSize,
  right: ImageSize,
  mode: ComparisonMode,
  amount: number,
) {
  const paneWidth = Math.max(left.width, right.width);
  const height = Math.max(left.height, right.height);
  const sideBySide = mode === "side-by-side";
  const position = Math.max(0, Math.min(100, amount)) / 100;
  const center = (image: ImageSize, paneX: number): Placement => ({
    width: image.width,
    height: image.height,
    x: paneX + Math.floor((paneWidth - image.width) / 2),
    y: Math.floor((height - image.height) / 2),
  });

  return {
    width: sideBySide ? paneWidth * 2 : paneWidth,
    height,
    left: center(left, 0),
    right: center(right, sideBySide ? paneWidth : 0),
    rightOpacity: mode === "overlay" ? position : 1,
    divider: mode === "slider" ? Math.round(paneWidth * position) : null,
  };
}

type ComparisonPlan = ReturnType<typeof planComparison>;

export async function encodeComparison(
  plan: ComparisonPlan,
  left: HTMLImageElement,
  right: HTMLImageElement,
): Promise<Blob> {
  const canvas = document.createElement("canvas");
  canvas.width = plan.width;
  canvas.height = plan.height;
  const context = canvas.getContext("2d");
  if (!context) throw new Error("Canvas is unavailable.");

  context.fillStyle = comparisonMatte;
  context.fillRect(0, 0, plan.width, plan.height);

  const draw = (
    image: HTMLImageElement,
    placement: Placement,
    start: number,
    end: number,
    opacity: number,
  ) => {
    if (end <= start || opacity === 0) return;
    context.save();
    context.beginPath();
    context.rect(start, 0, end - start, plan.height);
    context.clip();
    context.globalAlpha = opacity;
    context.drawImage(
      image,
      placement.x,
      placement.y,
      placement.width,
      placement.height,
    );
    context.restore();
  };

  draw(left, plan.left, 0, plan.divider ?? plan.width, 1);
  draw(right, plan.right, plan.divider ?? 0, plan.width, plan.rightOpacity);
  return new Promise<Blob>((resolve, reject) => {
    canvas.toBlob(
      (blob) =>
        blob ? resolve(blob) : reject(new Error("PNG encoding failed.")),
      "image/png",
    );
  });
}
