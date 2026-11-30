export type Point = Readonly<{ x: number; y: number }>;
export type Size = Readonly<{ width: number; height: number }>;
export type ImageRect = Point & Size;

type Ink = Readonly<{ color: string; size: number }>;
export type ShapeTool =
  "arrow" | "line" | "rectangle" | "roundedRectangle" | "ellipse";
export type EffectTool = "blur" | "pixelate";
export const STICKERS = {
  thumbsUp: "👍",
  check: "✅",
  cross: "❌",
  star: "⭐",
  warning: "⚠️",
} as const;
export type StickerSymbol = keyof typeof STICKERS;
export const HIGHLIGHTER_OPACITY = { min: 0.1, max: 0.8 } as const;
export const MAGNIFIER_ZOOM = { min: 1.5, max: 4 } as const;

export type TextFont = "sans" | "serif" | "monospace";

export type Annotation =
  | (Ink & Readonly<{ kind: ShapeTool; from: Point; to: Point }>)
  | (Ink & Readonly<{ kind: "freehand" | "marker"; points: readonly Point[] }>)
  | (Ink &
      Readonly<{
        kind: "highlighter";
        points: readonly Point[];
        opacity: number;
      }>)
  | (Ink & Readonly<{ kind: "text"; at: Point; text: string; font?: TextFont }>)
  | (Ink & Readonly<{ kind: "step"; at: Point; number: number }>)
  | Readonly<{
      kind: "sticker";
      at: Point;
      symbol: StickerSymbol;
      size: number;
    }>
  | Readonly<{ kind: "magnifier"; rect: ImageRect; zoom: number }>
  | Readonly<{ kind: EffectTool; rect: ImageRect; strength: number }>;
export type ImageTransform =
  | Readonly<{ kind: "crop"; rect: ImageRect }>
  | Readonly<{ kind: "rotate"; direction: "clockwise" | "counterclockwise" }>
  | Readonly<{ kind: "flip"; axis: "horizontal" | "vertical" }>
  | (Size & Readonly<{ kind: "resize" }>);
export type EditorOperation = Annotation | ImageTransform;

export type Framing = Readonly<{
  padding: number;
  borderWidth: number;
  borderColor: string;
  background: string;
  shadow: number;
}>;

export const FRAME_LIMITS = {
  padding: 256,
  borderWidth: 64,
  shadow: 64,
} as const;
export const DEFAULT_FRAMING: Framing = {
  padding: 0,
  borderWidth: 0,
  borderColor: "#ffffff",
  background: "transparent",
  shadow: 0,
};

/** Serializable edits. Reopen with the original image URL and its matching project. */
export type EditorProject = Readonly<{
  version: 1;
  source: Size;
  operations: readonly EditorOperation[];
  framing?: Framing;
}>;

export const MAX_RESIZE_SIDE = 16_384;
const MAX_RESIZE_PIXELS = 67_108_864;

type Matrix = readonly [number, number, number, number, number, number];

export function transformImage(
  size: Size,
  operation: ImageTransform,
): { size: Size; matrix: Matrix } {
  const { width, height } = size;
  switch (operation.kind) {
    case "crop":
      return {
        size: { width: operation.rect.width, height: operation.rect.height },
        matrix: [1, 0, 0, 1, -operation.rect.x, -operation.rect.y],
      };
    case "rotate":
      return {
        size: { width: height, height: width },
        matrix:
          operation.direction === "clockwise"
            ? [0, 1, -1, 0, height, 0]
            : [0, -1, 1, 0, 0, width],
      };
    case "flip":
      return {
        size,
        matrix:
          operation.axis === "horizontal"
            ? [-1, 0, 0, 1, width, 0]
            : [1, 0, 0, -1, 0, height],
      };
    case "resize":
      return {
        size: { width: operation.width, height: operation.height },
        matrix: [
          operation.width / width,
          0,
          0,
          operation.height / height,
          0,
          0,
        ],
      };
  }
}

export function isTransform(
  operation: EditorOperation,
): operation is ImageTransform {
  return (
    operation.kind === "crop" ||
    operation.kind === "rotate" ||
    operation.kind === "flip" ||
    operation.kind === "resize"
  );
}

export function dimensions(project: EditorProject): Size {
  return project.operations.reduce(
    (size, operation) =>
      isTransform(operation) ? transformImage(size, operation).size : size,
    project.source,
  );
}

export function createProject(source: Size): EditorProject {
  return {
    version: 1,
    source: { width: source.width, height: source.height },
    operations: [],
  };
}

function sameSize(first: Size, second: Size) {
  return first.width === second.width && first.height === second.height;
}

function validRect(rect: ImageRect, size: Size) {
  return (
    !!rect &&
    Number.isInteger(rect.x) &&
    Number.isInteger(rect.y) &&
    Number.isInteger(rect.width) &&
    Number.isInteger(rect.height) &&
    rect.x >= 0 &&
    rect.y >= 0 &&
    rect.width >= 1 &&
    rect.height >= 1 &&
    rect.x + rect.width <= size.width &&
    rect.y + rect.height <= size.height
  );
}

function validPoint(point: Point, size: Size) {
  return (
    !!point &&
    Number.isFinite(point.x) &&
    Number.isFinite(point.y) &&
    point.x >= 0 &&
    point.y >= 0 &&
    point.x <= size.width &&
    point.y <= size.height
  );
}

function validColor(color: unknown): color is string {
  return (
    typeof color === "string" &&
    color.length === 7 &&
    /^#[a-f\d]{6}$/i.test(color)
  );
}

function validInk(ink: Ink) {
  return validColor(ink.color) && validAnnotationSize(ink.size);
}

export function frameLayout(
  size: Size,
  framing?: Framing,
): { size: Size; image: ImageRect } {
  const margin = framing
    ? framing.padding + framing.borderWidth + framing.shadow * 2
    : 0;
  return {
    size: margin
      ? { width: size.width + 2 * margin, height: size.height + 2 * margin }
      : size,
    image: { x: margin, y: margin, width: size.width, height: size.height },
  };
}

export function validFraming(size: Size, framing?: Framing): boolean {
  if (framing === undefined) return true;
  return (
    !!framing &&
    typeof framing === "object" &&
    !Array.isArray(framing) &&
    (Object.keys(FRAME_LIMITS) as (keyof typeof FRAME_LIMITS)[]).every(
      (key) => {
        const value = framing[key];
        return (
          Number.isInteger(value) && value >= 0 && value <= FRAME_LIMITS[key]
        );
      },
    ) &&
    validColor(framing.borderColor) &&
    (framing.background === "transparent" || validColor(framing.background)) &&
    validResize(frameLayout(size, framing).size)
  );
}

function validAnnotationSize(size: number) {
  return Number.isFinite(size) && size >= 1 && size <= 256;
}

function validStroke(stroke: Ink & { points: readonly Point[] }, size: Size) {
  return (
    validInk(stroke) &&
    Array.isArray(stroke.points) &&
    stroke.points.length > 0 &&
    stroke.points.every((point) => validPoint(point, size))
  );
}

export function validResize({ width, height }: Size) {
  return (
    Number.isInteger(width) &&
    Number.isInteger(height) &&
    width >= 1 &&
    height >= 1 &&
    width <= MAX_RESIZE_SIDE &&
    height <= MAX_RESIZE_SIDE &&
    width * height <= MAX_RESIZE_PIXELS
  );
}

function validOperation(size: Size, operation: EditorOperation): boolean {
  switch (operation?.kind) {
    case "resize":
      return validResize(operation);
    case "crop":
      return validRect(operation.rect, size);
    case "rotate":
      return (
        operation.direction === "clockwise" ||
        operation.direction === "counterclockwise"
      );
    case "flip":
      return operation.axis === "horizontal" || operation.axis === "vertical";
    case "blur":
    case "pixelate":
      return (
        validRect(operation.rect, size) &&
        Number.isFinite(operation.strength) &&
        operation.strength >= 1 &&
        operation.strength <= 64
      );
    case "arrow":
    case "line":
    case "rectangle":
    case "roundedRectangle":
    case "ellipse":
      return (
        validInk(operation) &&
        validPoint(operation.from, size) &&
        validPoint(operation.to, size)
      );
    case "freehand":
    case "marker":
      return validStroke(operation, size);
    case "highlighter":
      return (
        validStroke(operation, size) &&
        Number.isFinite(operation.opacity) &&
        operation.opacity >= HIGHLIGHTER_OPACITY.min &&
        operation.opacity <= HIGHLIGHTER_OPACITY.max
      );
    case "sticker":
      return (
        validPoint(operation.at, size) &&
        typeof operation.symbol === "string" &&
        Object.prototype.hasOwnProperty.call(STICKERS, operation.symbol) &&
        validAnnotationSize(operation.size)
      );
    case "magnifier":
      return (
        validRect(operation.rect, size) &&
        Number.isFinite(operation.zoom) &&
        operation.zoom >= MAGNIFIER_ZOOM.min &&
        operation.zoom <= MAGNIFIER_ZOOM.max
      );
    case "text":
      return (
        validInk(operation) &&
        validPoint(operation.at, size) &&
        typeof operation.text === "string" &&
        operation.text.trim().length > 0 &&
        operation.text.length <= 500 &&
        (operation.font === undefined ||
          operation.font === "sans" ||
          operation.font === "serif" ||
          operation.font === "monospace")
      );
    case "step":
      return (
        validInk(operation) &&
        validPoint(operation.at, size) &&
        Number.isSafeInteger(operation.number) &&
        operation.number >= 1
      );
    default:
      return false;
  }
}

export function prepareProject(
  source: Size,
  initial?: EditorProject,
): EditorProject {
  if (!initial) return createProject(source);
  if (
    initial.version !== 1 ||
    !initial.source ||
    !sameSize(initial.source, source) ||
    !Array.isArray(initial.operations)
  ) {
    throw new Error("Invalid editor project");
  }
  let size = source;
  for (const operation of initial.operations) {
    if (!validOperation(size, operation))
      throw new Error("Invalid editor operation");
    if (isTransform(operation)) size = transformImage(size, operation).size;
  }
  if (!validFraming(size, initial.framing))
    throw new Error("Invalid editor framing");
  return initial;
}

type History = Readonly<{
  project: EditorProject;
  past: readonly EditorProject[];
  future: readonly EditorProject[];
}>;
type Action =
  | Readonly<{ type: "commit"; operation: EditorOperation }>
  | Readonly<{ type: "setFraming"; framing?: Framing }>
  | Readonly<{ type: "removeAnnotation"; index: number }>
  | Readonly<{ type: "removeAnnotations"; indices: readonly number[] }>
  | Readonly<{
      type: "transformAnnotations";
      indices: readonly number[];
      change: AnnotationTransform;
    }>
  | Readonly<{ type: "pasteAnnotations"; clipboard: AnnotationClipboard }>
  | Readonly<{ type: "reorderAnnotation"; index: number; offset: -1 | 1 }>
  | Readonly<{ type: "undo" | "redo" }>;

export function createHistory(project: EditorProject): History {
  return { project, past: [], future: [] };
}

export function canUndo({ project, past }: History) {
  return (
    past.length > 0 ||
    project.operations.length > 0 ||
    project.framing !== undefined
  );
}

export function annotationAt(
  operations: readonly EditorOperation[],
  index: number,
) {
  const operation = operations[index];
  if (operation && !isTransform(operation)) return operation;
}

function enclosingRect(points: readonly Point[], margin = 0): ImageRect {
  let left = Infinity;
  let top = Infinity;
  let right = -Infinity;
  let bottom = -Infinity;
  for (const { x, y } of points) {
    left = Math.min(left, x);
    top = Math.min(top, y);
    right = Math.max(right, x);
    bottom = Math.max(bottom, y);
  }
  return {
    x: left - margin,
    y: top - margin,
    width: right - left + 2 * margin,
    height: bottom - top + 2 * margin,
  };
}

function localBounds(annotation: Annotation): ImageRect {
  if ("rect" in annotation) return annotation.rect;
  if ("from" in annotation) {
    const margin =
      annotation.kind === "arrow"
        ? Math.max(10, annotation.size * 3)
        : annotation.size / 2;
    return enclosingRect([annotation.from, annotation.to], margin);
  }
  if ("points" in annotation)
    return enclosingRect(annotation.points, annotation.size / 2);
  if (annotation.kind === "text") {
    const lines = annotation.text.split("\n");
    return {
      ...annotation.at,
      width:
        Math.max(...lines.map((line) => line.length)) * annotation.size * 0.6,
      height: lines.length * annotation.size * 1.2,
    };
  }
  return enclosingRect([annotation.at], annotation.size / 2);
}

function intersect(a: ImageRect, b: ImageRect): ImageRect | undefined {
  const x = Math.max(a.x, b.x);
  const y = Math.max(a.y, b.y);
  const width = Math.min(a.x + a.width, b.x + b.width) - x;
  const height = Math.min(a.y + a.height, b.y + b.height) - y;
  if (width > 0 && height > 0) return { x, y, width, height };
}

const origin = { x: 0, y: 0 };
const identity: Matrix = [1, 0, 0, 1, 0, 0];
const opposite = (rect: ImageRect): Point => ({
  x: rect.x + rect.width,
  y: rect.y + rect.height,
});

function mapPoint([a, b, c, d, e, f]: Matrix, { x, y }: Point): Point {
  return { x: a * x + c * y + e, y: b * x + d * y + f };
}

function mapRect(matrix: Matrix, rect: ImageRect) {
  // The image transforms preserve axis alignment.
  return enclosingRect([
    mapPoint(matrix, rect),
    mapPoint(matrix, opposite(rect)),
  ]);
}

function compose(outer: Matrix, [a, b, c, d, e, f]: Matrix): Matrix {
  const [g, h, i, j, k, l] = outer;
  return [
    g * a + i * b,
    h * a + j * b,
    g * c + i * d,
    h * c + j * d,
    g * e + i * f + k,
    h * e + j * f + l,
  ];
}

function invert([a, b, c, d, e, f]: Matrix): Matrix {
  const det = a * d - b * c;
  return [
    d / det,
    -b / det,
    -c / det,
    a / det,
    (c * f - d * e) / det,
    (b * e - a * f) / det,
  ];
}

type Stage = {
  size: Size;
  end: number;
  toFinal: Matrix;
  fromFinal: Matrix;
  visible?: ImageRect;
};

type Layer = {
  index: number;
  annotation: Annotation;
  stage: number;
  bounds?: ImageRect;
};

function annotationLayout(project: EditorProject) {
  const stages: Stage[] = [];
  const layers: Layer[] = [];
  const transforms: ImageTransform[] = [];
  const matrices: Matrix[] = [];
  let size = project.source;
  for (const [index, operation] of project.operations.entries()) {
    if (isTransform(operation)) {
      const { size: next, matrix } = transformImage(size, operation);
      stages.push({ size, end: index, toFinal: identity, fromFinal: identity });
      transforms.push(operation);
      matrices.push(matrix);
      size = next;
    } else {
      layers.push({ index, annotation: operation, stage: stages.length });
    }
  }
  stages.push({
    size,
    end: project.operations.length,
    toFinal: identity,
    fromFinal: identity,
    visible: { ...origin, ...size },
  });
  // Work backwards through the crop/transform chain once per image stage.
  for (let index = matrices.length - 1; index >= 0; index--) {
    const stage = stages[index];
    const next = stages[index + 1];
    stage.toFinal = compose(next.toFinal, matrices[index]);
    stage.fromFinal = invert(stage.toFinal);
    stage.visible =
      next.visible &&
      intersect(mapRect(invert(matrices[index]), next.visible), {
        ...origin,
        ...stage.size,
      });
  }
  for (const layer of layers) {
    const stage = stages[layer.stage];
    const clipped =
      stage.visible && intersect(localBounds(layer.annotation), stage.visible);
    if (clipped) layer.bounds = mapRect(stage.toFinal, clipped);
  }
  return { stages, layers, transforms, size };
}

/** Approximate annotation outline in the finished image, excluding framing. */
export function annotationBounds(project: EditorProject, index: number) {
  return annotationLayout(project).layers.find((entry) => entry.index === index)
    ?.bounds;
}

function groupBounds(layers: readonly Layer[]): ImageRect | undefined {
  const corners = layers.flatMap(({ bounds }) =>
    bounds ? [bounds, opposite(bounds)] : [],
  );
  if (corners.length) return enclosingRect(corners);
}

export function selectionBounds(
  project: EditorProject,
  indices: readonly number[],
) {
  const selection = new Set(indices);
  return groupBounds(
    annotationLayout(project).layers.filter(({ index }) =>
      selection.has(index),
    ),
  );
}

export function pickAnnotations(
  project: EditorProject,
  selection: readonly number[],
  point: Point,
  toggle: boolean,
): readonly number[] {
  const { layers } = annotationLayout(project);
  let hit: number | undefined;
  for (let position = layers.length - 1; position >= 0; position--) {
    const { index, bounds } = layers[position];
    if (
      bounds &&
      point.x >= bounds.x &&
      point.x <= bounds.x + bounds.width &&
      point.y >= bounds.y &&
      point.y <= bounds.y + bounds.height
    ) {
      hit = index;
      break;
    }
  }
  if (hit === undefined) return toggle ? selection : [];
  if (!toggle) return selection.includes(hit) ? selection : [hit];
  return selection.includes(hit)
    ? selection.filter((index) => index !== hit)
    : [...selection, hit];
}

export type AnnotationTransform =
  { kind: "move"; delta: Point } | { kind: "resize"; scale: number };

function geometryBounds(annotation: Annotation) {
  if ("rect" in annotation) return annotation.rect;
  if ("from" in annotation)
    return enclosingRect([annotation.from, annotation.to]);
  if ("points" in annotation) return enclosingRect(annotation.points);
  return { ...annotation.at, width: 0, height: 0 };
}

function mapAnnotation(
  annotation: Annotation,
  map: (point: Point) => Point,
  scale: number,
  size: Size,
): Annotation {
  const point = (value: Point) => {
    const mapped = map(value);
    return { x: clamp(mapped.x, size.width), y: clamp(mapped.y, size.height) };
  };
  if ("rect" in annotation) {
    const rect = dragBounds(
      point(annotation.rect),
      point(opposite(annotation.rect)),
      size,
    );
    // A copied effect can round below one pixel when fitted to a smaller image.
    return {
      ...annotation,
      rect: {
        x: Math.min(rect.x, size.width - 1),
        y: Math.min(rect.y, size.height - 1),
        width: Math.max(1, rect.width),
        height: Math.max(1, rect.height),
      },
    };
  }
  const inkSize = Math.max(1, clamp(annotation.size * scale, 256));
  if ("from" in annotation)
    return {
      ...annotation,
      from: point(annotation.from),
      to: point(annotation.to),
      size: inkSize,
    };
  if ("points" in annotation)
    return {
      ...annotation,
      points: annotation.points.map(point),
      size: inkSize,
    };
  return { ...annotation, at: point(annotation.at), size: inkSize };
}

function translateLayers(
  layers: readonly Layer[],
  stages: readonly Stage[],
  bounds: ImageRect,
  size: Size,
  requested: Point,
) {
  let left = bounds.x;
  let top = bounds.y;
  let right = size.width - bounds.x - bounds.width;
  let bottom = size.height - bounds.y - bounds.height;
  for (const { annotation, stage: index } of layers) {
    const stage = stages[index];
    const geometry = mapRect(stage.toFinal, geometryBounds(annotation));
    const limit = mapRect(stage.toFinal, { ...origin, ...stage.size });
    left = Math.min(left, geometry.x - limit.x);
    top = Math.min(top, geometry.y - limit.y);
    right = Math.min(right, opposite(limit).x - opposite(geometry).x);
    bottom = Math.min(bottom, opposite(limit).y - opposite(geometry).y);
  }
  return {
    x: Math.max(-Math.max(0, left), Math.min(Math.max(0, right), requested.x)),
    y: Math.max(-Math.max(0, top), Math.min(Math.max(0, bottom), requested.y)),
  };
}

function translate(annotation: Annotation, stage: Stage, delta: Point) {
  const [a, b, c, d] = stage.fromFinal;
  const x = a * delta.x + c * delta.y;
  const y = b * delta.x + d * delta.y;
  // Round the offset for effects without changing the rectangle's extent.
  const offset =
    "rect" in annotation ? { x: Math.round(x), y: Math.round(y) } : { x, y };
  return mapAnnotation(
    annotation,
    (point) => ({ x: point.x + offset.x, y: point.y + offset.y }),
    1,
    stage.size,
  );
}

function scaleLimit(pivot: number, edge: number, boundary: number) {
  return edge === pivot ? Infinity : (boundary - pivot) / (edge - pivot);
}

function resizeLimit(
  layers: readonly Layer[],
  stages: readonly Stage[],
  bounds: ImageRect,
  size: Size,
  scale: number,
) {
  let min = 0;
  let max = Math.min(
    (size.width - bounds.x) / bounds.width,
    (size.height - bounds.y) / bounds.height,
  );
  for (const { annotation, stage: index } of layers) {
    const stage = stages[index];
    const pivot = mapPoint(stage.fromFinal, bounds);
    const geometry = geometryBounds(annotation);
    const end = opposite(geometry);
    for (const [anchor, edge, limit] of [
      [pivot.x, geometry.x, stage.size.width],
      [pivot.x, end.x, stage.size.width],
      [pivot.y, geometry.y, stage.size.height],
      [pivot.y, end.y, stage.size.height],
    ]) {
      if (edge !== anchor) {
        max = Math.min(
          max,
          scaleLimit(anchor, edge, edge > anchor ? limit : 0),
        );
        min = Math.max(
          min,
          scaleLimit(anchor, edge, edge > anchor ? 0 : limit),
        );
      }
    }
    if ("rect" in annotation)
      min = Math.max(min, 1 / Math.min(geometry.width, geometry.height));
    else if (!(
      "from" in annotation ||
      ("points" in annotation && annotation.points.length > 1)
    )) {
      min = Math.max(min, 1 / annotation.size);
      max = Math.min(max, 256 / annotation.size);
    }
  }
  return Math.max(Math.min(1, min), Math.min(Math.max(1, max), scale));
}

/** Applies the same finished-image change in each annotation's original stage. */
export function transformAnnotations(
  project: EditorProject,
  indices: readonly number[],
  change: AnnotationTransform,
): EditorProject {
  const { layers, stages, size } = annotationLayout(project);
  const selection = new Set(indices);
  const targets = layers.filter(
    ({ index, bounds }) => bounds && selection.has(index),
  );
  const bounds = groupBounds(targets);
  if (!bounds) return project;
  const replacements = new Map<number, Annotation>();
  if (change.kind === "move") {
    if (!Number.isFinite(change.delta.x) || !Number.isFinite(change.delta.y))
      return project;
    const delta = translateLayers(targets, stages, bounds, size, change.delta);
    if (!delta.x && !delta.y) return project;
    for (const { annotation, index, stage } of targets)
      replacements.set(index, translate(annotation, stages[stage], delta));
  } else {
    if (!Number.isFinite(change.scale) || change.scale <= 0) return project;
    const scale = resizeLimit(targets, stages, bounds, size, change.scale);
    if (scale === 1) return project;
    for (const { annotation, index, stage } of targets) {
      const pivot = mapPoint(stages[stage].fromFinal, bounds);
      replacements.set(
        index,
        mapAnnotation(
          annotation,
          ({ x, y }) => ({
            x: pivot.x + (x - pivot.x) * scale,
            y: pivot.y + (y - pivot.y) * scale,
          }),
          scale,
          stages[stage].size,
        ),
      );
    }
  }
  for (const { index, annotation, stage } of targets) {
    const next = replacements.get(index);
    if (!next || !validOperation(stages[stage].size, next)) return project;
    if (sameAnnotationGeometry(annotation, next)) replacements.delete(index);
  }
  if (!replacements.size) return project;
  const operations = project.operations.map(
    (operation, index) => replacements.get(index) ?? operation,
  );
  return { ...project, operations };
}

function samePoint(a: Point, b: Point) {
  return a.x === b.x && a.y === b.y;
}

function sameAnnotationGeometry(a: Annotation, b: Annotation) {
  if ("rect" in a && "rect" in b)
    return samePoint(a.rect, b.rect) && sameSize(a.rect, b.rect);
  if (!("size" in a && "size" in b) || a.size !== b.size) return false;
  if ("from" in a && "from" in b)
    return samePoint(a.from, b.from) && samePoint(a.to, b.to);
  if ("points" in a && "points" in b)
    return a.points.every((point, index) => samePoint(point, b.points[index]));
  return "at" in a && "at" in b && samePoint(a.at, b.at);
}

export type AnnotationClipboard = Readonly<{
  layers: readonly Readonly<{
    annotation: Annotation;
    stage: number;
    size: Size;
  }>[];
  transforms: readonly ImageTransform[];
}>;

export function copyAnnotations(
  project: EditorProject,
  indices: readonly number[],
): AnnotationClipboard {
  const { layers, stages, transforms } = annotationLayout(project);
  const selection = new Set(indices);
  return {
    layers: layers
      .filter(({ index }) => selection.has(index))
      .map(({ annotation, stage }) => ({
        annotation,
        stage,
        size: stages[stage].size,
      })),
    transforms,
  };
}

export function pasteAnnotations(
  project: EditorProject,
  clipboard: AnnotationClipboard,
) {
  if (!clipboard.layers.length) return;
  const { stages, transforms, size } = annotationLayout(project);
  let shared = 0;
  while (
    shared < clipboard.transforms.length &&
    clipboard.transforms[shared] === transforms[shared]
  )
    shared++;
  const copies: Layer[] = clipboard.layers.map(
    ({ annotation, stage, size: originalSize }) => {
      if (stage > shared) {
        // The original stage was undone. Fit the copy into the current image.
        stage = stages.length - 1;
        const scale = Math.min(
          1,
          size.width / originalSize.width,
          size.height / originalSize.height,
        );
        annotation = mapAnnotation(
          annotation,
          ({ x, y }) => ({ x: x * scale, y: y * scale }),
          scale,
          size,
        );
      }
      const destination = stages[stage];
      const clipped =
        destination.visible &&
        intersect(localBounds(annotation), destination.visible);
      return {
        index: destination.end,
        annotation,
        stage,
        bounds: clipped && mapRect(destination.toFinal, clipped),
      };
    },
  );
  const bounds = groupBounds(copies);
  const delta = bounds
    ? translateLayers(copies, stages, bounds, size, { x: 12, y: 12 })
    : origin;
  const insertions = new Map<number, Annotation[]>();
  for (const { index, annotation, stage } of copies) {
    const shifted = translate(annotation, stages[stage], delta);
    const copy = validOperation(stages[stage].size, shifted)
      ? shifted
      : annotation;
    if (!validOperation(stages[stage].size, copy)) return;
    const existing = insertions.get(index);
    if (existing) existing.push(copy);
    else insertions.set(index, [copy]);
  }
  const operations: EditorOperation[] = [];
  const indices: number[] = [];
  for (let index = 0; index <= project.operations.length; index++) {
    for (const copy of insertions.get(index) ?? []) {
      indices.push(operations.length);
      operations.push(copy);
    }
    if (index < project.operations.length)
      operations.push(project.operations[index]);
  }
  return { operations, indices };
}

function sameFraming(a: Framing, b: Framing) {
  return (
    a.padding === b.padding &&
    a.borderWidth === b.borderWidth &&
    a.borderColor === b.borderColor &&
    a.background === b.background &&
    a.shadow === b.shadow
  );
}

export function editorHistory(history: History, action: Action): History {
  const { project, past, future } = history;
  const { operations } = project;
  const record = (next: EditorProject): History => ({
    project: next,
    past: [...past, project],
    future: [],
  });
  switch (action.type) {
    case "commit": {
      const size = dimensions(project);
      const { operation } = action;
      if (
        !validOperation(size, operation) ||
        (operation.kind === "resize" && sameSize(size, operation)) ||
        (operation.kind === "crop" && sameSize(size, operation.rect)) ||
        (isTransform(operation) &&
          !validFraming(transformImage(size, operation).size, project.framing))
      )
        return history;
      return record({ ...project, operations: [...operations, operation] });
    }
    case "setFraming": {
      const { framing } = action;
      if (!validFraming(dimensions(project), framing)) return history;
      if (framing) {
        return sameFraming(framing, project.framing ?? DEFAULT_FRAMING)
          ? history
          : record({ ...project, framing });
      }
      return project.framing
        ? record({ ...createProject(project.source), operations })
        : history;
    }
    case "removeAnnotation":
      return annotationAt(operations, action.index)
        ? record({
            ...project,
            operations: operations.filter((_, index) => index !== action.index),
          })
        : history;
    case "removeAnnotations": {
      const selection = new Set(action.indices);
      const next = operations.filter(
        (operation, index) => isTransform(operation) || !selection.has(index),
      );
      return next.length === operations.length
        ? history
        : record({ ...project, operations: next });
    }
    case "transformAnnotations": {
      const next = transformAnnotations(project, action.indices, action.change);
      return next === project ? history : record(next);
    }
    case "pasteAnnotations": {
      const pasted = pasteAnnotations(project, action.clipboard);
      return pasted
        ? record({ ...project, operations: pasted.operations })
        : history;
    }
    case "reorderAnnotation": {
      const { index, offset } = action;
      const target = index + offset;
      const annotation = annotationAt(operations, index);
      const neighbor = annotationAt(operations, target);
      if (!annotation || !neighbor) return history;
      const next = [...operations];
      next[index] = neighbor;
      next[target] = annotation;
      return record({ ...project, operations: next });
    }
    case "undo": {
      if (!canUndo(history)) return history;
      // Edits made before reopening have their original operation-by-operation undo order.
      const previous =
        past[past.length - 1] ??
        (project.framing
          ? { ...createProject(project.source), operations }
          : { ...project, operations: operations.slice(0, -1) });
      return {
        project: previous,
        past: past.slice(0, -1),
        future: [project, ...future],
      };
    }
    case "redo":
      return future.length
        ? {
            project: future[0],
            past: [...past, project],
            future: future.slice(1),
          }
        : history;
  }
}

export function nextStep(project: EditorProject): number {
  return project.operations.reduce(
    (number, operation) =>
      operation.kind === "step"
        ? Math.max(number, operation.number + 1)
        : number,
    1,
  );
}

const clamp = (number: number, limit: number) =>
  Math.max(0, Math.min(limit, number));

export function pointerInImage(
  client: Point,
  canvas: { left: number; top: number } & Size,
  image: Size,
): Point {
  return {
    x: clamp(
      ((client.x - canvas.left) * image.width) / canvas.width,
      image.width,
    ),
    y: clamp(
      ((client.y - canvas.top) * image.height) / canvas.height,
      image.height,
    ),
  };
}

export function dragBounds(from: Point, to: Point, size: Size): ImageRect {
  const x = clamp(Math.round(Math.min(from.x, to.x)), size.width);
  const y = clamp(Math.round(Math.min(from.y, to.y)), size.height);
  const right = clamp(Math.round(Math.max(from.x, to.x)), size.width);
  const bottom = clamp(Math.round(Math.max(from.y, to.y)), size.height);
  return { x, y, width: right - x, height: bottom - y };
}
