import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
} from "react";
import {
  Compositor,
  encodeCanvas,
  showPreview,
  type EditorFormat,
} from "./canvas";
import {
  DEFAULT_FRAMING,
  FRAME_LIMITS,
  HIGHLIGHTER_OPACITY,
  MAGNIFIER_ZOOM,
  MAX_RESIZE_SIDE,
  STICKERS,
  annotationAt,
  canUndo,
  copyAnnotations,
  createHistory,
  dimensions,
  dragBounds,
  editorHistory,
  frameLayout,
  isTransform,
  nextStep,
  pasteAnnotations,
  pickAnnotations,
  pointerInImage,
  prepareProject,
  selectionBounds,
  transformAnnotations,
  validFraming,
  validResize,
  type Annotation,
  type AnnotationClipboard,
  type AnnotationTransform,
  type EditorOperation,
  type EditorProject,
  type Framing,
  type ImageRect,
  type Point,
  type StickerSymbol,
  type TextFont,
} from "./model";
import { editorStrings, type EditorLanguage } from "./strings";
import "./editor.css";

export type EditorProps = {
  sourceUrl: string;
  language?: EditorLanguage;
  /** Project to reopen when this editor mounts or its source URL changes. */
  initialProject?: EditorProject;
  onProjectChange?: (project: EditorProject) => void;
  rememberTool?: boolean;
  format?: EditorFormat;
  /** JPEG/WebP quality as a 0–1 fraction or a 0–100 percentage. */
  quality?: number;
  onSave: (blob: Blob, project: EditorProject) => void | Promise<void>;
  onClose: () => void;
};

const tools = [
  "arrow",
  "line",
  "rectangle",
  "roundedRectangle",
  "ellipse",
  "freehand",
  "marker",
  "highlighter",
  "text",
  "step",
  "sticker",
  "magnifier",
  "blur",
  "pixelate",
] as const;
const stickerSymbols = Object.keys(STICKERS) as StickerSymbol[];
type AnnotationTool = (typeof tools)[number];
type Tool = AnnotationTool | "crop";
const lastToolKey = "shotbeam.editorTool";

function readLastTool(): AnnotationTool {
  try {
    const saved = localStorage.getItem(lastToolKey);
    return tools.find((tool) => tool === saved) ?? "arrow";
  } catch {
    return "arrow";
  }
}
type Drag = {
  id: number;
  from: Point;
  to: Point;
  points: readonly Point[];
  edit?: { indices: readonly number[]; resize?: ImageRect };
};

function annotationChange({ from, to, edit }: Drag): AnnotationTransform {
  const delta = { x: to.x - from.x, y: to.y - from.y };
  if (!edit?.resize) return { kind: "move", delta };
  const { width, height } = edit.resize;
  // Project the drag onto the selection's diagonal for proportional resizing.
  const change =
    (delta.x * width + delta.y * height) / (width ** 2 + height ** 2);
  return { kind: "resize", scale: Math.max(0.001, 1 + change) };
}
const transforms: {
  label: "rotateLeft" | "rotateRight" | "flipHorizontal" | "flipVertical";
  glyph: string;
  operation: EditorOperation;
}[] = [
  {
    label: "rotateLeft",
    glyph: "↺",
    operation: { kind: "rotate", direction: "counterclockwise" },
  },
  {
    label: "rotateRight",
    glyph: "↻",
    operation: { kind: "rotate", direction: "clockwise" },
  },
  {
    label: "flipHorizontal",
    glyph: "↔",
    operation: { kind: "flip", axis: "horizontal" },
  },
  {
    label: "flipVertical",
    glyph: "↕",
    operation: { kind: "flip", axis: "vertical" },
  },
];

type LoadResult =
  | { image: HTMLImageElement; project: EditorProject }
  | "sourceError"
  | "projectError";

export function Editor(props: EditorProps) {
  return <EditorSource key={props.sourceUrl} {...props} />;
}

function EditorSource(props: EditorProps) {
  const { sourceUrl, onClose, language = "en" } = props;
  const text = editorStrings[language];
  const [initialProject] = useState(() => props.initialProject);
  const [result, setResult] = useState<LoadResult>();

  useEffect(() => {
    const image = new Image();
    let active = true;
    image.onload = () => {
      if (!active) return;
      try {
        const project = prepareProject(
          { width: image.naturalWidth, height: image.naturalHeight },
          initialProject,
        );
        setResult({ image, project });
      } catch {
        setResult("projectError");
      }
    };
    image.onerror = () => {
      if (active) setResult("sourceError");
    };
    try {
      const url = new URL(sourceUrl, document.baseURI);
      if (
        /^https?:$/.test(url.protocol) &&
        url.origin !== window.location.origin
      )
        image.crossOrigin = "anonymous";
      if (sourceUrl) image.src = url.href;
      else setResult("sourceError");
    } catch {
      setResult("sourceError");
    }
    return () => {
      active = false;
      image.onload = null;
      image.onerror = null;
    };
  }, [sourceUrl, initialProject]);

  if (result && typeof result !== "string")
    return <EditorWorkspace {...props} {...result} />;
  return (
    <section className="sb-editor" lang={language} aria-label={text.title}>
      <header className="sb-editor__header">
        <h2>{text.title}</h2>
        <button type="button" onClick={onClose}>
          {text.close}
        </button>
      </header>
      <p className="sb-editor__placeholder" role={result ? "alert" : "status"}>
        {text[result ?? "loading"]}
      </p>
    </section>
  );
}

function EditorWorkspace({
  image,
  project: initial,
  language = "en",
  onProjectChange,
  rememberTool = false,
  onSave,
  onClose,
  format,
  quality,
}: EditorProps & { image: HTMLImageElement; project: EditorProject }) {
  const text = editorStrings[language];
  const [history, dispatch] = useReducer(editorHistory, initial, createHistory);
  const { project, future } = history;
  const emitted = useRef(project);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const compositor = useRef<Compositor | null>(null);
  const gesture = useRef<Drag | null>(null);
  const clipboard = useRef<AnnotationClipboard | undefined>(undefined);
  const [hasClipboard, setHasClipboard] = useState(false);
  const savingLock = useRef(false);
  const [saving, setSaving] = useState(false);
  const [renderError, setRenderError] = useState(false);
  const [error, setError] = useState<
    "saveError" | "resizeError" | "frameError"
  >();
  const [tool, setTool] = useState<Tool>(() =>
    rememberTool ? readLastTool() : "arrow",
  );
  const [color, setColor] = useState("#ef4659");
  const [thickness, setThickness] = useState(5);
  const [fontSize, setFontSize] = useState(32);
  const [font, setFont] = useState<TextFont>("sans");
  const [stepSize, setStepSize] = useState(36);
  const [markerSize, setMarkerSize] = useState(16);
  const [highlightSize, setHighlightSize] = useState(20);
  const [highlightColor, setHighlightColor] = useState("#ffe44d");
  const [highlightOpacity, setHighlightOpacity] = useState(0.35);
  const [sticker, setSticker] = useState<StickerSymbol>("thumbsUp");
  const [stickerSize, setStickerSize] = useState(48);
  const [magnifierZoom, setMagnifierZoom] = useState(2);
  const [strength, setStrength] = useState(12);
  const [label, setLabel] = useState("");
  const [drag, setDrag] = useState<Drag | null>(null);
  const [crop, setCrop] = useState<ImageRect>();
  const [resize, setResize] = useState<{ width: string; height: string }>();
  const [framing, setFraming] = useState<Framing>();
  const [showLayers, setShowLayers] = useState(false);
  const [selection, setSelection] = useState<readonly number[]>([]);
  const selectedIndex = selection.length === 1 ? selection[0] : undefined;
  const [zoom, setZoom] = useState<"fit" | number>("fit");
  const [available, setAvailable] = useState({ width: 0, height: 0 });
  const size = dimensions(project);
  const framingValid = validFraming(size, framing);
  const previewFraming = framing && framingValid ? framing : project.framing;
  const { size: output, image: imageRect } = frameLayout(size, previewFraming);
  const previewProject = useMemo(
    () =>
      drag?.edit
        ? transformAnnotations(
            project,
            drag.edit.indices,
            annotationChange(drag),
          )
        : project,
    [project, drag],
  );
  const selected = useMemo(
    () =>
      selection.length ? selectionBounds(previewProject, selection) : undefined,
    [previewProject, selection],
  );
  const isEffect = tool === "blur" || tool === "pixelate";
  const fitScale =
    available.width > 0 && available.height > 0
      ? Math.min(
          1,
          available.width / output.width,
          available.height / output.height,
        )
      : 1;
  const scale = zoom === "fit" ? fitScale : zoom / 100;
  const zoomPercent = Math.round(scale * 100);
  const zoomSteps = [10, 25, 50, 75, 100, 125, 150, 200, 300, 400];
  const zoomIn = zoomSteps.find((step) => step > zoomPercent);
  const zoomOut = zoomSteps.filter((step) => step < zoomPercent).pop();
  const cropRect =
    tool === "crop" && drag ? dragBounds(drag.from, drag.to, size) : crop;

  useEffect(() => {
    if (emitted.current !== project) {
      emitted.current = project;
      onProjectChange?.(project);
    }
  }, [project, onProjectChange]);

  useLayoutEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const observer = new ResizeObserver(([entry]) => {
      const { width, height } = entry.contentRect;
      setAvailable({ width, height });
    });
    observer.observe(stage);
    return () => observer.disconnect();
  }, []);

  function annotation(activeTool: Tool, gesture: Drag): Annotation | undefined {
    const { from, to, points } = gesture;
    switch (activeTool) {
      case "crop":
        return;
      case "text":
        return label.trim()
          ? {
              kind: "text",
              at: from,
              text: label.trim(),
              color,
              size: fontSize,
              font,
            }
          : undefined;
      case "step":
        return {
          kind: "step",
          at: from,
          number: nextStep(project),
          color,
          size: stepSize,
        };
      case "sticker":
        return {
          kind: "sticker",
          at: from,
          symbol: sticker,
          size: stickerSize,
        };
      case "freehand":
        return { kind: "freehand", points, color, size: thickness };
      case "marker":
        return { kind: "marker", points, color, size: markerSize };
      case "highlighter":
        return {
          kind: "highlighter",
          points,
          color: highlightColor,
          size: highlightSize,
          opacity: highlightOpacity,
        };
      case "blur":
      case "pixelate":
      case "magnifier": {
        const rect = dragBounds(from, to, size);
        if (!rect.width || !rect.height) return;
        return activeTool === "magnifier"
          ? { kind: "magnifier", rect, zoom: magnifierZoom }
          : { kind: activeTool, rect, strength };
      }
      case "arrow":
      case "line":
      case "rectangle":
      case "roundedRectangle":
      case "ellipse": {
        const visible =
          activeTool === "arrow" || activeTool === "line"
            ? from.x !== to.x || from.y !== to.y
            : from.x !== to.x && from.y !== to.y;
        return visible
          ? { kind: activeTool, from, to, color, size: thickness }
          : undefined;
      }
    }
  }

  const draft =
    drag &&
    !drag.edit &&
    tool !== "text" &&
    tool !== "step" &&
    tool !== "sticker"
      ? annotation(tool, drag)
      : undefined;
  useLayoutEffect(() => {
    if (!canvasRef.current) return;
    try {
      compositor.current ??= new Compositor(image);
      showPreview(
        canvasRef.current,
        compositor.current.render(
          previewProject.operations,
          previewFraming,
          draft,
        ),
      );
      setRenderError(false);
    } catch {
      compositor.current = null;
      setRenderError(true);
    }
  }, [image, previewProject.operations, previewFraming, draft]);

  function resetInteraction() {
    gesture.current = null;
    setDrag(null);
    setCrop(undefined);
    setResize(undefined);
    setFraming(undefined);
    setShowLayers(false);
    setSelection([]);
  }

  function applyFraming() {
    if (!framing || !framingValid) return;
    dispatch({ type: "setFraming", framing });
    resetInteraction();
  }

  function reorderAnnotation(offset: -1 | 1) {
    if (
      selectedIndex === undefined ||
      !annotationAt(project.operations, selectedIndex + offset)
    )
      return;
    dispatch({ type: "reorderAnnotation", index: selectedIndex, offset });
    setSelection([selectedIndex + offset]);
  }

  function removeSelection() {
    if (!selection.length || gesture.current) return;
    dispatch({ type: "removeAnnotations", indices: selection });
    setSelection([]);
  }

  function copySelection() {
    if (!selection.length || gesture.current) return false;
    const copied = copyAnnotations(project, selection);
    if (!copied.layers.length) return false;
    clipboard.current = copied;
    setHasClipboard(true);
    return true;
  }

  function pasteSelection() {
    if (
      !clipboard.current ||
      gesture.current ||
      renderError ||
      resize ||
      framing ||
      tool === "crop"
    )
      return false;
    const pasted = pasteAnnotations(project, clipboard.current);
    if (!pasted) return false;
    setError(undefined);
    dispatch({ type: "pasteAnnotations", clipboard: clipboard.current });
    setShowLayers(true);
    setSelection(pasted.indices);
    return true;
  }

  function commit(operation: EditorOperation) {
    setError(undefined);
    dispatch({ type: "commit", operation });
  }

  function chooseTool(next: Tool) {
    resetInteraction();
    setError(undefined);
    setTool(next);
  }

  function moveHistory(type: "undo" | "redo") {
    resetInteraction();
    setError(undefined);
    dispatch({ type });
  }

  function point(event: PointerEvent<HTMLCanvasElement>) {
    const bounds = event.currentTarget.getBoundingClientRect();
    const xScale = bounds.width / output.width;
    const yScale = bounds.height / output.height;
    return pointerInImage(
      { x: event.clientX, y: event.clientY },
      {
        left: bounds.left + imageRect.x * xScale,
        top: bounds.top + imageRect.y * yScale,
        width: size.width * xScale,
        height: size.height * yScale,
      },
      size,
    );
  }

  function startDrag(event: PointerEvent<HTMLCanvasElement>) {
    if (
      !event.isPrimary ||
      event.button !== 0 ||
      gesture.current ||
      saving ||
      renderError ||
      resize ||
      framing
    )
      return;
    const bounds = event.currentTarget.getBoundingClientRect();
    const x =
      ((event.clientX - bounds.left) / bounds.width) * output.width -
      imageRect.x;
    const y =
      ((event.clientY - bounds.top) / bounds.height) * output.height -
      imageRect.y;
    const inside = x >= 0 && y >= 0 && x <= size.width && y <= size.height;
    const from = point(event);
    const next: Drag = { id: event.pointerId, from, to: from, points: [from] };
    if (showLayers) {
      event.currentTarget.focus({ preventScroll: true });
      const toggle = event.shiftKey || event.ctrlKey || event.metaKey;
      const handle =
        selected &&
        !toggle &&
        Math.abs(x - selected.x - selected.width) * scale <= 7 &&
        Math.abs(y - selected.y - selected.height) * scale <= 7;
      if (handle) {
        next.edit = { indices: selection, resize: selected };
      } else {
        const picked = inside
          ? pickAnnotations(project, selection, from, toggle)
          : toggle
            ? selection
            : [];
        setSelection(picked);
        if (toggle || !picked.length) return;
        next.edit = { indices: picked };
      }
    } else if (!inside || (tool === "text" && !label.trim())) {
      return;
    }
    event.currentTarget.focus({ preventScroll: true });
    event.currentTarget.setPointerCapture(event.pointerId);
    gesture.current = next;
    setCrop(undefined);
    setDrag(next);
  }

  function advanceDrag(event: PointerEvent<HTMLCanvasElement>) {
    const current = gesture.current;
    if (current?.id !== event.pointerId) return;
    const to = point(event);
    if (to.x === current.to.x && to.y === current.to.y) return current;
    const next = {
      ...current,
      to,
      points:
        !current.edit &&
        (tool === "freehand" || tool === "marker" || tool === "highlighter")
          ? [...current.points, to]
          : current.points,
    };
    gesture.current = next;
    return next;
  }

  function finishDrag(event: PointerEvent<HTMLCanvasElement>) {
    const final = advanceDrag(event);
    if (!final) return;
    gesture.current = null;
    setDrag(null);
    if (final.edit) {
      dispatch({
        type: "transformAnnotations",
        indices: final.edit.indices,
        change: annotationChange(final),
      });
    } else if (tool === "crop") {
      const bounds = dragBounds(final.from, final.to, size);
      if (
        bounds.width &&
        bounds.height &&
        (bounds.width !== size.width || bounds.height !== size.height)
      )
        setCrop(bounds);
    } else {
      const operation = annotation(tool, final);
      if (operation) commit(operation);
    }
  }

  function cancelDrag(event: PointerEvent<HTMLCanvasElement>) {
    if (gesture.current?.id !== event.pointerId) return;
    gesture.current = null;
    setDrag(null);
  }

  function applyCrop() {
    if (!crop) return;
    commit({ kind: "crop", rect: crop });
    chooseTool("arrow");
  }

  function applyResize() {
    if (!resize) return;
    const requested = {
      width: Number(resize.width),
      height: Number(resize.height),
    };
    if (!validResize(requested)) {
      setError("resizeError");
      return;
    }
    if (!validFraming(requested, project.framing)) {
      setError("frameError");
      return;
    }
    commit({ kind: "resize", ...requested });
    setResize(undefined);
  }

  async function save() {
    if (savingLock.current || renderError || gesture.current || crop || framing)
      return;
    savingLock.current = true;
    setSaving(true);
    setError(undefined);
    try {
      compositor.current ??= new Compositor(image);
      const blob = await encodeCanvas(
        compositor.current.render(project.operations, project.framing),
        format,
        quality,
      );
      await onSave(blob, project);
    } catch {
      setError("saveError");
    } finally {
      savingLock.current = false;
      setSaving(false);
    }
  }

  function handleKeys(event: KeyboardEvent<HTMLElement>) {
    if (saving) return;
    if (
      event.key === "Escape" &&
      (crop || drag || resize || framing || showLayers || tool === "crop")
    ) {
      event.preventDefault();
      chooseTool("arrow");
      return;
    }
    if (event.key === "Enter" && crop && event.target === canvasRef.current) {
      event.preventDefault();
      applyCrop();
      return;
    }
    if (
      event.target instanceof HTMLElement &&
      event.target.closest("input, textarea, [contenteditable]")
    )
      return;
    if (event.key === "Delete" && showLayers && selection.length) {
      event.preventDefault();
      removeSelection();
      return;
    }
    if ((!event.ctrlKey && !event.metaKey) || event.altKey) return;
    switch (event.key.toLowerCase()) {
      case "c":
        if (copySelection()) event.preventDefault();
        break;
      case "v":
        if (pasteSelection()) event.preventDefault();
        break;
      case "z":
      case "y":
        event.preventDefault();
        moveHistory(
          event.shiftKey || event.key.toLowerCase() === "y" ? "redo" : "undo",
        );
        break;
      case "s":
        event.preventDefault();
        void save();
        break;
    }
  }

  const toolHints: Partial<Record<Tool, string>> = {
    crop: crop ? text.cropReady : text.cropHint,
    text: text.textHint,
    step: text.stepHint,
    sticker: text.stickerHint,
    magnifier: text.magnifierHint,
    blur: text.effectHint,
    pixelate: text.effectHint,
  };
  const hint = showLayers
    ? text.layersHint
    : resize || framing
      ? null
      : (toolHints[tool] ?? text.dragHint);
  const layers = showLayers
    ? project.operations.flatMap((operation, index) =>
        isTransform(operation) ? [] : [{ operation, index }],
      )
    : [];
  type SizeControl = {
    label: string;
    value: number;
    set: (value: number) => void;
    min: number;
    max: number;
  };
  const specificSizes: Partial<Record<Tool, SizeControl>> = {
    text: {
      label: text.fontSize,
      value: fontSize,
      set: setFontSize,
      min: 10,
      max: 128,
    },
    step: {
      label: text.stepSize,
      value: stepSize,
      set: setStepSize,
      min: 10,
      max: 128,
    },
    sticker: {
      label: text.stickerSize,
      value: stickerSize,
      set: setStickerSize,
      min: 10,
      max: 128,
    },
    marker: {
      label: text.thickness,
      value: markerSize,
      set: setMarkerSize,
      min: 1,
      max: 80,
    },
    highlighter: {
      label: text.thickness,
      value: highlightSize,
      set: setHighlightSize,
      min: 1,
      max: 80,
    },
  };
  const sizeControl = specificSizes[tool] ?? {
    label: text.thickness,
    value: thickness,
    set: setThickness,
    min: 1,
    max: 40,
  };

  return (
    <section
      className="sb-editor"
      lang={language}
      aria-label={text.title}
      onKeyDown={handleKeys}
    >
      <header className="sb-editor__header">
        <h2>{text.title}</h2>
        <div className="sb-editor__group">
          <button type="button" onClick={onClose} disabled={saving}>
            {text.close}
          </button>
          <button
            className="sb-editor__accent"
            type="button"
            onClick={() => void save()}
            disabled={saving || renderError || !!drag || !!crop || !!framing}
          >
            {saving ? text.saving : text.save}
          </button>
        </div>
      </header>
      <div className="sb-editor__bar">
        <div
          className="sb-editor__group"
          role="group"
          aria-label={text.history}
        >
          <button
            type="button"
            onClick={() => moveHistory("undo")}
            disabled={saving || !canUndo(history)}
          >
            {text.undo}
          </button>
          <button
            type="button"
            onClick={() => moveHistory("redo")}
            disabled={saving || !future.length}
          >
            {text.redo}
          </button>
        </div>
        <div
          className="sb-editor__group sb-editor__transforms"
          role="group"
          aria-label={text.transforms}
        >
          <button
            type="button"
            aria-pressed={tool === "crop"}
            onClick={() => chooseTool(tool === "crop" ? "arrow" : "crop")}
            disabled={saving || renderError}
          >
            {text.crop}
          </button>
          <button
            type="button"
            aria-pressed={!!resize}
            onClick={() => {
              chooseTool("arrow");
              if (!resize)
                setResize({
                  width: String(size.width),
                  height: String(size.height),
                });
            }}
            disabled={saving || renderError}
          >
            {text.resize}
          </button>
          <button
            type="button"
            aria-pressed={!!framing}
            onClick={() => {
              chooseTool("arrow");
              if (!framing) setFraming(project.framing ?? DEFAULT_FRAMING);
            }}
            disabled={saving || (renderError && !framing)}
          >
            {text.framing}
          </button>
          {transforms.map(({ label, glyph, operation }) => (
            <button
              className="sb-editor__glyph"
              type="button"
              key={label}
              title={text[label]}
              aria-label={text[label]}
              onClick={() => {
                chooseTool("arrow");
                commit(operation);
              }}
              disabled={saving || renderError}
            >
              {glyph}
            </button>
          ))}
        </div>
      </div>
      <div
        className="sb-editor__bar sb-editor__tools"
        role="group"
        aria-label={text.annotations}
      >
        <button
          type="button"
          aria-pressed={showLayers}
          disabled={saving || renderError}
          onClick={() => {
            chooseTool("arrow");
            if (!showLayers) setShowLayers(true);
          }}
        >
          {text.layers}
        </button>
        {tools.map((entry) => (
          <button
            type="button"
            key={entry}
            aria-pressed={tool === entry && !resize && !framing && !showLayers}
            disabled={saving || renderError}
            onClick={() => {
              chooseTool(entry);
              if (rememberTool) {
                try {
                  localStorage.setItem(lastToolKey, entry);
                } catch {
                  // The selected tool still works for this project.
                }
              }
            }}
          >
            {text[entry]}
          </button>
        ))}
      </div>
      <div className="sb-editor__options">
        {resize ? (
          <form
            className="sb-editor__group"
            noValidate
            onSubmit={(event) => {
              event.preventDefault();
              applyResize();
            }}
          >
            {(["width", "height"] as const).map((side) => (
              <label key={side}>
                {text[side]}{" "}
                <input
                  type="number"
                  min={1}
                  max={MAX_RESIZE_SIDE}
                  step={1}
                  value={resize[side]}
                  disabled={saving}
                  onChange={(event) => {
                    setError(undefined);
                    setResize({ ...resize, [side]: event.target.value });
                  }}
                />
              </label>
            ))}
            <button type="submit" disabled={saving}>
              {text.applyResize}
            </button>
            <button
              type="button"
              onClick={() => chooseTool("arrow")}
              disabled={saving}
            >
              {text.cancel}
            </button>
          </form>
        ) : framing ? (
          <form
            className="sb-editor__group"
            onSubmit={(event) => {
              event.preventDefault();
              applyFraming();
            }}
          >
            {(["padding", "borderWidth", "shadow"] as const).map((field) => (
              <label key={field}>
                {text[field]}
                <input
                  type="range"
                  min={0}
                  max={FRAME_LIMITS[field]}
                  value={framing[field]}
                  disabled={saving}
                  onChange={(event) =>
                    setFraming({
                      ...framing,
                      [field]: event.target.valueAsNumber,
                    })
                  }
                />
                <output>{framing[field]} px</output>
              </label>
            ))}
            <label>
              {text.borderColor}
              <input
                type="color"
                value={framing.borderColor}
                onChange={(event) =>
                  setFraming({ ...framing, borderColor: event.target.value })
                }
              />
            </label>
            <label>
              <input
                type="checkbox"
                checked={framing.background !== "transparent"}
                onChange={(event) =>
                  setFraming({
                    ...framing,
                    background: event.target.checked
                      ? "#203040"
                      : "transparent",
                  })
                }
              />
              {text.background}
            </label>
            {framing.background !== "transparent" && (
              <input
                type="color"
                aria-label={text.backgroundColor}
                value={framing.background}
                onChange={(event) =>
                  setFraming({ ...framing, background: event.target.value })
                }
              />
            )}
            <button
              type="submit"
              disabled={!framingValid || renderError || saving}
            >
              {text.applyFraming}
            </button>
            <button type="button" onClick={() => chooseTool("arrow")}>
              {text.cancel}
            </button>
            <button
              type="button"
              disabled={!project.framing || saving}
              onClick={() => {
                dispatch({ type: "setFraming" });
                resetInteraction();
              }}
            >
              {text.clearFraming}
            </button>
          </form>
        ) : showLayers ? (
          <div className="sb-editor__group">
            <select
              aria-label={text.layers}
              multiple
              size={Math.max(1, Math.min(4, layers.length))}
              disabled={!layers.length || saving || !!drag}
              value={selection.map(String)}
              onChange={(event) =>
                setSelection(
                  Array.from(event.currentTarget.selectedOptions, ({ value }) =>
                    Number(value),
                  ),
                )
              }
            >
              {!layers.length && <option disabled>{text.emptyLayers}</option>}
              {layers
                .map(({ operation, index }, layer) => (
                  <option key={index} value={index}>
                    {layer + 1}. {text[operation.kind]}
                    {operation.kind === "step"
                      ? ` ${operation.number}`
                      : operation.kind === "text"
                        ? ` · ${operation.text.slice(0, 40)}`
                        : ""}
                  </option>
                ))
                .reverse()}
            </select>
            {([-1, 1] as const).map((offset) => (
              <button
                key={offset}
                type="button"
                disabled={
                  saving ||
                  !!drag ||
                  selectedIndex === undefined ||
                  !annotationAt(project.operations, selectedIndex + offset)
                }
                onClick={() => reorderAnnotation(offset)}
              >
                {offset === -1 ? text.sendBackward : text.bringForward}
              </button>
            ))}
            <button
              type="button"
              disabled={saving || !!drag || !selection.length}
              onClick={removeSelection}
            >
              {text.removeLayer}
            </button>
            <button
              type="button"
              disabled={saving || !!drag || !selection.length}
              onClick={copySelection}
            >
              {text.copyLayers}
            </button>
            <button
              type="button"
              disabled={saving || !!drag || renderError || !hasClipboard}
              onClick={pasteSelection}
            >
              {text.pasteLayers}
            </button>
          </div>
        ) : tool === "crop" ? (
          <div className="sb-editor__group">
            <button
              type="button"
              onClick={applyCrop}
              disabled={!crop || saving}
            >
              {text.applyCrop}
            </button>
            <button
              type="button"
              onClick={() => chooseTool("arrow")}
              disabled={saving}
            >
              {text.cancel}
            </button>
          </div>
        ) : isEffect ? (
          <label>
            {text.strength}{" "}
            <input
              type="range"
              min={2}
              max={48}
              value={strength}
              disabled={saving || renderError}
              onChange={(event) => setStrength(event.target.valueAsNumber)}
            />
            <output>{strength} px</output>
          </label>
        ) : tool === "magnifier" ? (
          <label>
            {text.magnification}{" "}
            <input
              type="range"
              min={MAGNIFIER_ZOOM.min}
              max={MAGNIFIER_ZOOM.max}
              step={0.5}
              value={magnifierZoom}
              disabled={saving || renderError}
              onChange={(event) => setMagnifierZoom(event.target.valueAsNumber)}
            />
            <output>{magnifierZoom}×</output>
          </label>
        ) : (
          <div className="sb-editor__group">
            {tool === "sticker" ? (
              <div
                className="sb-editor__group"
                role="group"
                aria-label={text.sticker}
              >
                {stickerSymbols.map((symbol) => (
                  <button
                    type="button"
                    className="sb-editor__glyph"
                    key={symbol}
                    aria-label={text.stickerSymbols[symbol]}
                    title={text.stickerSymbols[symbol]}
                    aria-pressed={sticker === symbol}
                    disabled={saving || renderError}
                    onClick={() => setSticker(symbol)}
                  >
                    {STICKERS[symbol]}
                  </button>
                ))}
              </div>
            ) : (
              <label>
                {text.color}{" "}
                <input
                  type="color"
                  value={tool === "highlighter" ? highlightColor : color}
                  disabled={saving || renderError}
                  onChange={(event) =>
                    (tool === "highlighter" ? setHighlightColor : setColor)(
                      event.target.value,
                    )
                  }
                />
              </label>
            )}
            <label>
              {sizeControl.label}{" "}
              <input
                type="range"
                min={sizeControl.min}
                max={sizeControl.max}
                value={sizeControl.value}
                disabled={saving || renderError}
                onChange={(event) =>
                  sizeControl.set(event.target.valueAsNumber)
                }
              />
              <output>{sizeControl.value} px</output>
            </label>
            {tool === "highlighter" && (
              <label>
                {text.opacity}{" "}
                <input
                  type="range"
                  min={HIGHLIGHTER_OPACITY.min}
                  max={HIGHLIGHTER_OPACITY.max}
                  step={0.05}
                  value={highlightOpacity}
                  disabled={saving || renderError}
                  onChange={(event) =>
                    setHighlightOpacity(event.target.valueAsNumber)
                  }
                />
                <output>{Math.round(highlightOpacity * 100)}%</output>
              </label>
            )}
            {tool === "text" && (
              <label>
                {text.fontFamily}{" "}
                <select
                  value={font}
                  disabled={saving || renderError}
                  onChange={(event) => setFont(event.target.value as TextFont)}
                >
                  <option value="sans">{text.fontSans}</option>
                  <option value="serif">{text.fontSerif}</option>
                  <option value="monospace">{text.fontMono}</option>
                </select>
              </label>
            )}
            {tool === "text" && (
              <label>
                {text.labelText}{" "}
                <input
                  type="text"
                  maxLength={500}
                  value={label}
                  disabled={saving || renderError}
                  onChange={(event) => setLabel(event.target.value)}
                />
              </label>
            )}
            {tool === "step" && (
              <span>
                {text.nextStep} <strong>{nextStep(project)}</strong>
              </span>
            )}
          </div>
        )}
      </div>
      <div className="sb-editor__stage" ref={stageRef}>
        <div className="sb-editor__mat">
          <div
            className="sb-editor__image"
            data-cursor={
              drag?.edit?.resize
                ? "nwse-resize"
                : drag?.edit
                  ? "grabbing"
                  : resize || framing || showLayers
                    ? "default"
                    : tool === "text"
                      ? "text"
                      : "crosshair"
            }
            hidden={renderError}
            style={{
              width: output.width * scale,
              height: output.height * scale,
            }}
          >
            <canvas
              ref={canvasRef}
              tabIndex={0}
              aria-label={text.canvas}
              onPointerDown={startDrag}
              onPointerMove={(event) => {
                const next = advanceDrag(event);
                if (next) setDrag(next);
              }}
              onPointerUp={finishDrag}
              onPointerCancel={cancelDrag}
              onLostPointerCapture={cancelDrag}
            />
            {cropRect && cropRect.width > 0 && cropRect.height > 0 && (
              <div
                className="sb-editor__crop-mask"
                aria-hidden="true"
                style={{
                  left: imageRect.x * scale,
                  top: imageRect.y * scale,
                  width: size.width * scale,
                  height: size.height * scale,
                }}
              >
                <div
                  className="sb-editor__crop-rect"
                  style={{
                    left: cropRect.x * scale,
                    top: cropRect.y * scale,
                    width: cropRect.width * scale,
                    height: cropRect.height * scale,
                  }}
                />
              </div>
            )}
            {selected && (
              <div
                className="sb-editor__selection"
                aria-hidden="true"
                style={{
                  left: (imageRect.x + selected.x) * scale,
                  top: (imageRect.y + selected.y) * scale,
                  width: selected.width * scale,
                  height: selected.height * scale,
                }}
              >
                <span className="sb-editor__resize-handle" />
              </div>
            )}
          </div>
        </div>
      </div>
      <footer className="sb-editor__footer">
        {error || renderError || !framingValid ? (
          <span className="sb-editor__error" role="alert">
            {text[error ?? (!framingValid ? "frameError" : "renderError")]}
          </span>
        ) : (
          <span>{hint}</span>
        )}
        <div className="sb-editor__group" role="group" aria-label={text.zoom}>
          <span className="sb-editor__dimensions">
            {output.width} × {output.height} px
          </span>
          <button
            type="button"
            aria-pressed={zoom === "fit"}
            onClick={() => setZoom("fit")}
          >
            {text.fit}
          </button>
          <button
            type="button"
            aria-pressed={zoom === 100}
            onClick={() => setZoom(100)}
          >
            {text.actualSize}
          </button>
          <button
            type="button"
            aria-label={text.zoomOut}
            disabled={zoomOut === undefined}
            onClick={() => zoomOut !== undefined && setZoom(zoomOut)}
          >
            −
          </button>
          <output aria-label={text.zoom}>{zoomPercent}%</output>
          <button
            type="button"
            aria-label={text.zoomIn}
            disabled={zoomIn === undefined}
            onClick={() => zoomIn !== undefined && setZoom(zoomIn)}
          >
            +
          </button>
        </div>
      </footer>
    </section>
  );
}
