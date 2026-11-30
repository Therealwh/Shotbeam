import { describe, expect, it } from "vitest";
import {
  annotationBounds,
  copyAnnotations,
  pickAnnotations,
  createHistory,
  createProject,
  dimensions,
  dragBounds,
  editorHistory,
  frameLayout,
  nextStep,
  pointerInImage,
  prepareProject,
  transformImage,
  type EditorOperation,
} from "./model";

const size = { width: 120, height: 80 };
const rotate = { kind: "rotate", direction: "clockwise" } as const;
const flip = { kind: "flip", axis: "vertical" } as const;
const step = {
  kind: "step",
  at: { x: 15, y: 20 },
  color: "#ff0000",
  size: 30,
  number: 1,
} as const;

describe("editor project", () => {
  it("uses the dimensions after each transform and ignores annotation sizes", () => {
    const operations: EditorOperation[] = [
      rotate,
      { kind: "crop", rect: { x: 5, y: 10, width: 55, height: 80 } },
      { kind: "resize", width: 110, height: 160 },
      flip,
      step,
    ];
    expect(dimensions({ ...createProject(size), operations })).toEqual({
      width: 110,
      height: 160,
    });
  });

  it("reopens serialized commands against a source of the expected size", () => {
    const original = { ...createProject(size), operations: [rotate, step] };
    const restored = prepareProject(size, JSON.parse(JSON.stringify(original)));
    expect(restored).toEqual(original);
    expect(dimensions(restored)).toEqual({ width: 80, height: 120 });
    expect(() =>
      prepareProject({ width: 80, height: 120 }, original),
    ).toThrow();
  });

  it("reopens legacy and selected text fonts and rejects arbitrary font values", () => {
    const text = {
      kind: "text",
      at: { x: 10, y: 10 },
      color: "#112233",
      size: 20,
      text: "Shotbeam",
    } as const;
    const original = {
      ...createProject(size),
      operations: [text, { ...text, font: "monospace" as const }],
    };
    expect(prepareProject(size, JSON.parse(JSON.stringify(original)))).toEqual(
      original,
    );
    expect(() =>
      prepareProject(
        size,
        JSON.parse(
          JSON.stringify({
            ...original,
            operations: [{ ...text, font: "invalid" }],
          }),
        ),
      ),
    ).toThrow();
  });

  const newAnnotations = [
    {
      kind: "line",
      from: { x: 8, y: 9 },
      to: { x: 2, y: 9 },
      color: "#112233",
      size: 2,
    },
    {
      kind: "roundedRectangle",
      from: { x: 8, y: 9 },
      to: { x: 2, y: 3 },
      color: "#112233",
      size: 2,
    },
    { kind: "marker", points: [{ x: 1, y: 2 }], color: "#112233", size: 16 },
    {
      kind: "highlighter",
      points: [
        { x: 1, y: 2 },
        { x: 5, y: 2 },
      ],
      color: "#ffe44d",
      size: 20,
      opacity: 0.35,
    },
    { kind: "sticker", at: { x: 5, y: 9 }, symbol: "thumbsUp", size: 32 },
    { kind: "magnifier", rect: { x: 2, y: 1, width: 8, height: 9 }, zoom: 2 },
  ] as const;

  it("commits and reopens version 1 annotations in the resized image's coordinates", () => {
    const resize = { kind: "resize", width: 10, height: 10 } as const;
    let history = createHistory({
      ...createProject(size),
      operations: [resize],
    });
    for (const operation of newAnnotations) {
      history = editorHistory(history, { type: "commit", operation });
    }
    expect(history.project.operations).toEqual([resize, ...newAnnotations]);
    const restored = prepareProject(
      size,
      JSON.parse(JSON.stringify(history.project)),
    );
    const undone = editorHistory(createHistory(restored), { type: "undo" });
    expect(undone.project.operations).toEqual([
      resize,
      ...newAnnotations.slice(0, -1),
    ]);
    expect(editorHistory(undone, { type: "redo" }).project).toEqual(restored);
  });

  it.each([
    ["line endpoint", { ...newAnnotations[0], to: { x: 11, y: 9 } }],
    [
      "rounded rectangle endpoint",
      { ...newAnnotations[1], from: { x: -1, y: 9 } },
    ],
    ["marker without points", { ...newAnnotations[2], points: [] }],
    ["highlighter opacity", { ...newAnnotations[3], opacity: 0.9 }],
    ["sticker symbol", { ...newAnnotations[4], symbol: "arbitrary" }],
    ["sticker size", { ...newAnnotations[4], size: 257 }],
    [
      "magnifier bounds",
      { ...newAnnotations[5], rect: { x: 3, y: 1, width: 8, height: 9 } },
    ],
    ["magnifier zoom", { ...newAnnotations[5], zoom: 1 }],
  ])("rejects an invalid %s in a saved project", (_, operation) => {
    const initial = JSON.stringify({
      ...createProject(size),
      operations: [{ kind: "resize", width: 10, height: 10 }, operation],
    });
    expect(() => prepareProject(size, JSON.parse(initial))).toThrow(
      "Invalid editor operation",
    );
  });

  it("assigns step numbers from the current project after undo", () => {
    const initial = createHistory({
      ...createProject(size),
      operations: [step],
    });
    const withTwo = editorHistory(initial, {
      type: "commit",
      operation: { ...step, number: 2 },
    });
    expect(nextStep(withTwo.project)).toBe(3);
    expect(nextStep(editorHistory(withTwo, { type: "undo" }).project)).toBe(2);
  });
});

describe("project framing", () => {
  const framing = {
    padding: 10,
    borderWidth: 2,
    borderColor: "#ffffff",
    background: "#203040",
    shadow: 4,
  };

  it("reopens version 1 framing outside the final image dimensions", () => {
    const document = { ...createProject(size), operations: [rotate], framing };
    const project = prepareProject(size, JSON.parse(JSON.stringify(document)));
    expect(dimensions(project)).toEqual({ width: 80, height: 120 });
    expect(frameLayout(dimensions(project), framing)).toEqual({
      size: { width: 120, height: 160 },
      image: { x: 20, y: 20, width: 80, height: 120 },
    });
    expect(project).toEqual(document);
  });

  it.each([
    null,
    [],
    { ...framing, padding: 257 },
    { ...framing, padding: 1.5 },
    { ...framing, borderWidth: -1 },
    { ...framing, borderColor: "white" },
    { ...framing, background: "#fff" },
    { ...framing, shadow: 65 },
  ])("rejects malformed version 1 framing %j", (invalid) => {
    const document = JSON.stringify({
      ...createProject(size),
      framing: invalid,
    });
    expect(() => prepareProject(size, JSON.parse(document))).toThrow();
  });

  it("rejects a frame whose output crosses the pixel budget after resizing", () => {
    const project = { ...createProject(size), framing };
    const operation = { kind: "resize", width: 8192, height: 8192 } as const;
    const initial = createHistory(project);
    expect(editorHistory(initial, { type: "commit", operation })).toBe(initial);
    const document = { ...project, operations: [operation] };
    expect(() => prepareProject(size, document)).toThrow();
  });

  it("undoes and redoes replacing or clearing framing", () => {
    const initial = createHistory({
      ...createProject(size),
      operations: [step],
    });
    const framed = editorHistory(initial, { type: "setFraming", framing });
    expect(framed.project.framing).toEqual(framing);
    const cleared = editorHistory(framed, { type: "setFraming" });
    expect(cleared.project).toEqual(initial.project);
    const undo = editorHistory(cleared, { type: "undo" });
    expect(undo.project).toEqual(framed.project);
    expect(editorHistory(undo, { type: "redo" }).project).toEqual(
      initial.project,
    );
  });
});

describe("annotation layers", () => {
  const line = {
    kind: "line",
    from: { x: 8, y: 9 },
    to: { x: 2, y: 9 },
    color: "#112233",
    size: 2,
  } as const;

  it("shows a selected annotation in its rotated and cropped location", () => {
    const crop = {
      kind: "crop",
      rect: { x: 70, y: 0, width: 10, height: 8 },
    } as const;
    const project = {
      ...createProject(size),
      operations: [line, rotate, crop],
    };
    expect(annotationBounds(project, 0)).toEqual({
      x: 0,
      y: 1,
      width: 2,
      height: 7,
    });
  });

  it("returns no outline for an annotation fully clipped by a crop", () => {
    const crop = {
      kind: "crop",
      rect: { x: 50, y: 50, width: 20, height: 20 },
    } as const;
    const project = { ...createProject(size), operations: [line, crop] };
    expect(annotationBounds(project, 0)).toBeUndefined();
  });

  it("removes an annotation before a transform and restores it with undo", () => {
    const initial = createHistory({
      ...createProject(size),
      operations: [step, rotate, line],
    });
    const removed = editorHistory(initial, {
      type: "removeAnnotation",
      index: 0,
    });
    expect(removed.project.operations).toEqual([rotate, line]);
    const undo = editorHistory(removed, { type: "undo" });
    expect(undo.project).toEqual(initial.project);
    expect(editorHistory(undo, { type: "redo" }).project).toEqual(
      removed.project,
    );
  });

  it("picks the topmost visible annotation and toggles selection with a modifier", () => {
    const project = {
      ...createProject(size),
      operations: [line, { ...line }, step],
    };
    expect(pickAnnotations(project, [], { x: 5, y: 9 }, false)).toEqual([2]);
    expect(pickAnnotations(project, [0], { x: 5, y: 9 }, true)).toEqual([0, 2]);
    expect(pickAnnotations(project, [0, 2], { x: 5, y: 9 }, true)).toEqual([0]);
    expect(pickAnnotations(project, [0, 2], { x: 5, y: 9 }, false)).toEqual([
      0, 2,
    ]);
    expect(pickAnnotations(project, [0, 2], { x: 100, y: 70 }, false)).toEqual(
      [],
    );
  });

  it("pastes a copied snapshot in its original stages and undoes the entire paste", () => {
    const project = {
      ...createProject(size),
      operations: [line, rotate, step],
    };
    const clipboard = copyAnnotations(project, [2, 0]);
    const initial = editorHistory(createHistory(project), {
      type: "removeAnnotations",
      indices: [0, 2],
    });
    const pasted = editorHistory(initial, {
      type: "pasteAnnotations",
      clipboard,
    });
    expect(pasted.project.operations).toEqual([
      { ...line, from: { x: 20, y: 1 }, to: { x: 14, y: 1 } },
      rotate,
      { ...step, at: { x: 23, y: 32 } },
    ]);
    expect(editorHistory(pasted, { type: "undo" }).project).toBe(
      initial.project,
    );
    expect(
      editorHistory(editorHistory(pasted, { type: "undo" }), { type: "redo" })
        .project,
    ).toBe(pasted.project);
  });

  it("keeps a one-pixel copied effect valid when its original resize is undone", () => {
    const resize = { kind: "resize", width: 1000, height: 1000 } as const;
    const effect = {
      kind: "pixelate",
      rect: { x: 999, y: 999, width: 1, height: 1 },
      strength: 12,
    } as const;
    const project = { ...createProject(size), operations: [resize, effect] };
    const clipboard = copyAnnotations(project, [1]);
    const removedEffect = editorHistory(createHistory(project), {
      type: "undo",
    });
    const removedResize = editorHistory(removedEffect, { type: "undo" });
    const pasted = editorHistory(removedResize, {
      type: "pasteAnnotations",
      clipboard,
    });
    expect(pasted.project.operations).toEqual([
      { ...effect, rect: { x: 92, y: 79, width: 1, height: 1 } },
    ]);
    expect(prepareProject(size, pasted.project)).toBe(pasted.project);
  });

  it("shrinks a one-pixel stroke without reducing its stroke width below one", () => {
    const thinLine = { ...line, size: 1 };
    const initial = createHistory({
      ...createProject(size),
      operations: [thinLine],
    });
    const resized = editorHistory(initial, {
      type: "transformAnnotations",
      indices: [0],
      change: { kind: "resize", scale: 0.5 },
    });
    expect(resized.project.operations).toEqual([
      { ...thinLine, from: { x: 4.75, y: 8.75 }, to: { x: 1.75, y: 8.75 } },
    ]);
  });

  it("resizes a single effect through crop, flip, and image resize", () => {
    const effect = {
      kind: "pixelate",
      rect: { x: 20, y: 10, width: 10, height: 8 },
      strength: 12,
    } as const;
    const transforms = [
      { kind: "crop", rect: { x: 10, y: 5, width: 50, height: 40 } },
      { kind: "flip", axis: "horizontal" },
      { kind: "resize", width: 100, height: 40 },
    ] as const;
    const initial = createHistory({
      ...createProject(size),
      operations: [effect, ...transforms],
    });
    const resized = editorHistory(initial, {
      type: "transformAnnotations",
      indices: [0],
      change: { kind: "resize", scale: 1.5 },
    });
    expect(resized.project.operations).toEqual([
      { ...effect, rect: { x: 15, y: 10, width: 15, height: 12 } },
      ...transforms,
    ]);
    expect(annotationBounds(resized.project, 0)).toEqual({
      x: 60,
      y: 5,
      width: 30,
      height: 12,
    });
  });

  it("moves a group in finished image pixels while preserving its transform stages", () => {
    const initial = createHistory({
      ...createProject(size),
      operations: [line, rotate, step],
    });
    const moved = editorHistory(initial, {
      type: "transformAnnotations",
      indices: [0, 2],
      change: { kind: "move", delta: { x: 4, y: 6 } },
    });
    expect(moved.project.operations).toEqual([
      { ...line, from: { x: 14, y: 5 }, to: { x: 8, y: 5 } },
      rotate,
      { ...step, at: { x: 19, y: 26 } },
    ]);
    const undone = editorHistory(moved, { type: "undo" });
    expect(undone.project).toBe(initial.project);
    expect(editorHistory(undone, { type: "redo" }).project).toBe(moved.project);
  });

  it("resizes a group from its top-left corner and keeps effect rectangles integral", () => {
    const blur = {
      kind: "blur",
      rect: { x: 20, y: 15, width: 10, height: 8 },
      strength: 12,
    } as const;
    const initial = createHistory({
      ...createProject(size),
      operations: [line, blur, step],
    });
    const resized = editorHistory(initial, {
      type: "transformAnnotations",
      indices: [0, 1],
      change: { kind: "resize", scale: 2 },
    });
    expect(resized.project.operations).toEqual([
      { ...line, from: { x: 15, y: 10 }, to: { x: 3, y: 10 }, size: 4 },
      { ...blur, rect: { x: 39, y: 22, width: 20, height: 16 } },
      step,
    ]);
    expect(
      prepareProject(size, JSON.parse(JSON.stringify(resized.project))),
    ).toEqual(resized.project);
    expect(editorHistory(resized, { type: "undo" }).project).toBe(
      initial.project,
    );
  });

  it("clamps a shared translation at the image edges and leaves no-op gestures out of history", () => {
    const edge = { ...line, from: { x: 4, y: 10 }, to: { x: 1, y: 10 } };
    const initial = createHistory({
      ...createProject(size),
      operations: [edge, line, rotate],
    });
    expect(
      editorHistory(initial, {
        type: "transformAnnotations",
        indices: [0, 1],
        change: { kind: "move", delta: { x: 0, y: -100 } },
      }),
    ).toBe(initial);
    const moved = editorHistory(initial, {
      type: "transformAnnotations",
      indices: [0, 1],
      change: { kind: "move", delta: { x: 100, y: 10 } },
    });
    expect(moved.project.operations).toEqual([
      { ...edge, from: { x: 14, y: 2 }, to: { x: 11, y: 2 } },
      { ...line, from: { x: 18, y: 1 }, to: { x: 12, y: 1 } },
      rotate,
    ]);
  });

  it("deletes a selection as one history entry without deleting a transform", () => {
    const initial = createHistory({
      ...createProject(size),
      operations: [line, rotate, step],
    });
    const removed = editorHistory(initial, {
      type: "removeAnnotations",
      indices: [0, 1, 2],
    });
    expect(removed.project.operations).toEqual([rotate]);
    expect(editorHistory(removed, { type: "undo" }).project).toBe(
      initial.project,
    );
  });

  it("reorders adjacent annotations without permitting edits to transform positions", () => {
    const initial = createHistory({
      ...createProject(size),
      operations: [rotate, step, line],
    });
    expect(editorHistory(initial, { type: "removeAnnotation", index: 0 })).toBe(
      initial,
    );
    expect(
      editorHistory(initial, {
        type: "reorderAnnotation",
        index: 1,
        offset: -1,
      }),
    ).toBe(initial);
    const reordered = editorHistory(initial, {
      type: "reorderAnnotation",
      index: 1,
      offset: 1,
    });
    expect(reordered.project.operations).toEqual([rotate, line, step]);
    expect(editorHistory(reordered, { type: "undo" }).project).toEqual(
      initial.project,
    );
    expect(
      prepareProject(size, JSON.parse(JSON.stringify(reordered.project))),
    ).toEqual(reordered.project);
  });
});

describe("editor history", () => {
  it("undoes and redoes restored commands in the order they were added", () => {
    const project = { ...createProject(size), operations: [rotate, flip] };
    const initial = createHistory(project);
    const undone = editorHistory(initial, { type: "undo" });
    expect(undone.project.operations).toEqual([rotate]);
    expect(editorHistory(undone, { type: "redo" }).project).toEqual(project);
    expect(initial.project.operations).toEqual([rotate, flip]);
  });

  it("clears redo only after an actual edit", () => {
    const initial = createHistory({
      ...createProject(size),
      operations: [rotate],
    });
    const undone = editorHistory(initial, { type: "undo" });
    const noOp = editorHistory(undone, {
      type: "commit",
      operation: { kind: "resize", ...size },
    });
    expect(noOp).toBe(undone);
    const branched = editorHistory(noOp, { type: "commit", operation: step });
    expect(
      editorHistory(branched, { type: "redo" }).project.operations,
    ).toEqual([step]);
  });

  it("rejects invalid crops and resize dimensions without changing the project", () => {
    const initial = createHistory(createProject(size));
    for (const operation of [
      { kind: "crop", rect: { x: 119, y: 0, width: 2, height: 10 } },
      { kind: "resize", width: 0, height: 40 },
      { kind: "resize", width: 120, height: Number.NaN },
    ] as const) {
      expect(editorHistory(initial, { type: "commit", operation })).toBe(
        initial,
      );
    }
  });
});

describe("canvas geometry", () => {
  it("maps a scaled canvas pointer back to image pixels and clamps it at the edge", () => {
    const canvas = { left: 20, top: 40, width: 60, height: 40 };
    expect(pointerInImage({ x: 35, y: 60 }, canvas, size)).toEqual({
      x: 30,
      y: 40,
    });
    expect(pointerInImage({ x: 88, y: 10 }, canvas, size)).toEqual({
      x: 120,
      y: 0,
    });
  });

  it("normalizes a crop dragged up and left and keeps its integer bounds in frame", () => {
    expect(dragBounds({ x: 140, y: 90 }, { x: 12.2, y: 20.7 }, size)).toEqual({
      x: 12,
      y: 21,
      width: 108,
      height: 59,
    });
  });

  it.each([
    [rotate, [0, 1, -1, 0, 80, 0]],
    [{ kind: "rotate", direction: "counterclockwise" }, [0, -1, 1, 0, 0, 120]],
    [flip, [1, 0, 0, -1, 0, 80]],
    [{ kind: "flip", axis: "horizontal" }, [-1, 0, 0, 1, 120, 0]],
    [
      { kind: "crop", rect: { x: 8, y: 9, width: 17, height: 21 } },
      [1, 0, 0, 1, -8, -9],
    ],
    [{ kind: "resize", width: 90, height: 40 }, [0.75, 0, 0, 0.5, 0, 0]],
  ] as const)(
    "maps image and annotation pixels for $kind",
    (operation, matrix) => {
      expect(transformImage(size, operation).matrix).toEqual(matrix);
    },
  );
});
