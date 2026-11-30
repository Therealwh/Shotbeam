import { useEffect, useId, useRef, useState, type PointerEvent } from "react";
import {
  encodeComparison,
  planComparison,
  type ComparisonMode,
} from "./comparison";
import "./gameCompare.css";

export type ComparisonSource = {
  url: string;
  label?: string;
};

export type GameCompareProps = {
  /** Supply a screenshot to control this slot, or omit it to show a local file picker. */
  left?: ComparisonSource;
  right?: ComparisonSource;
  /** Receives the current composition at native resolution as a PNG. */
  onExport?: (png: Blob) => void | Promise<void>;
  interactiveShare?: { label: string; open: () => void };
  publication?: {
    label: string;
    pendingLabel: string;
    errorMessage: string;
    open: (png: Blob) => Promise<void>;
  };
};

type ImageResult = { input: string | File; image: HTMLImageElement | null };

function useComparisonSource(provided?: ComparisonSource) {
  const [file, setFile] = useState<File>();
  const [result, setResult] = useState<ImageResult>();
  const input = provided?.url ?? file;
  const label = provided ? provided.label : file?.name;

  useEffect(() => {
    if (!input) return;
    const url = typeof input === "string" ? input : URL.createObjectURL(input);
    const image = new Image();
    image.onload = () => {
      setResult({
        input,
        image: image.naturalWidth && image.naturalHeight ? image : null,
      });
    };
    image.onerror = () => setResult({ input, image: null });
    image.src = url;
    return () => {
      image.onload = null;
      image.onerror = null;
      if (typeof input !== "string") URL.revokeObjectURL(url);
    };
  }, [input]);

  const current = result?.input === input ? result : undefined;
  return {
    label,
    setFile,
    image: current?.image ?? undefined,
    loading: Boolean(input) && !current,
    error: input === "" || current?.image === null,
  };
}

const modes = [
  ["side-by-side", "Side by side"],
  ["overlay", "Overlay"],
  ["slider", "Slider"],
] as const;

type ComparisonPlan = ReturnType<typeof planComparison>;

function placedImage(
  placement: ComparisonPlan["left"],
  plan: ComparisonPlan,
  start = 0,
  end = plan.width,
) {
  return {
    left: `${(placement.x / plan.width) * 100}%`,
    top: `${(placement.y / plan.height) * 100}%`,
    width: `${(placement.width / plan.width) * 100}%`,
    height: `${(placement.height / plan.height) * 100}%`,
    clipPath: `inset(0 ${Math.max(0, ((placement.x + placement.width - end) / placement.width) * 100)}% 0 ${Math.max(0, ((start - placement.x) / placement.width) * 100)}%)`,
  };
}

export function GameCompare({
  left,
  right,
  onExport,
  interactiveShare,
  publication,
}: GameCompareProps) {
  const id = useId();
  const before = useComparisonSource(left);
  const after = useComparisonSource(right);
  const [mode, setMode] = useState<ComparisonMode>("side-by-side");
  const [opacity, setOpacity] = useState(50);
  const [wipe, setWipe] = useState(50);
  const [zoom, setZoom] = useState(100);
  const [pending, setPending] = useState<"export" | "publication">();
  const [outputError, setOutputError] = useState<string>();
  const range = useRef<HTMLInputElement>(null);

  const leftImage = before.image;
  const rightImage = after.image;
  const plan =
    leftImage &&
    rightImage &&
    planComparison(
      { width: leftImage.naturalWidth, height: leftImage.naturalHeight },
      { width: rightImage.naturalWidth, height: rightImage.naturalHeight },
      mode,
      mode === "overlay" ? opacity : wipe,
    );
  const slider = mode === "slider" && !!plan;

  function moveDivider(event: PointerEvent<HTMLDivElement>) {
    const bounds = event.currentTarget.getBoundingClientRect();
    if (bounds.width === 0) return;
    const percent = ((event.clientX - bounds.left) / bounds.width) * 100;
    setWipe(Math.round(Math.max(0, Math.min(100, percent))));
  }

  async function outputPng(action: "export" | "publication") {
    const output = action === "export" ? onExport : publication?.open;
    if (!output || !plan || !leftImage || !rightImage || pending) return;
    setPending(action);
    setOutputError(undefined);
    try {
      await output(await encodeComparison(plan, leftImage, rightImage));
    } catch {
      setOutputError(
        (action === "publication" && publication?.errorMessage) ||
          "Could not export the comparison as a PNG.",
      );
    } finally {
      setPending(undefined);
    }
  }

  const loading = before.loading || after.loading;
  const single = leftImage ?? rightImage;
  const divider =
    plan && plan.divider !== null
      ? `${(plan.divider / plan.width) * 100}%`
      : undefined;

  return (
    <section className="game-compare" aria-labelledby={`${id}-title`}>
      <header className="game-compare__bar">
        <h2 id={`${id}-title`}>Compare screenshots</h2>
        {(interactiveShare || onExport || publication) && (
          <div className="game-compare__actions">
            {interactiveShare && (
              <button
                type="button"
                disabled={!plan || Boolean(pending)}
                onClick={interactiveShare.open}
              >
                {interactiveShare.label}
              </button>
            )}
            {onExport && (
              <button
                type="button"
                disabled={!plan || Boolean(pending)}
                onClick={() => void outputPng("export")}
              >
                {pending === "export" ? "Exporting…" : "Export PNG"}
              </button>
            )}
            {publication && (
              <button
                type="button"
                disabled={!plan || Boolean(pending)}
                onClick={() => void outputPng("publication")}
              >
                {pending === "publication"
                  ? publication.pendingLabel
                  : publication.label}
              </button>
            )}
          </div>
        )}
      </header>

      <div className="game-compare__sources">
        {(
          [
            ["Left screenshot", left, before],
            ["Right screenshot", right, after],
          ] as const
        ).map(([label, controlled, slot], index) => (
          <div className="game-compare__source" key={label}>
            <label htmlFor={controlled ? undefined : `${id}-file-${index}`}>
              {label}
            </label>
            {controlled ? (
              <span title={controlled.label}>
                {controlled.label ?? "Supplied by Shotbeam"}
              </span>
            ) : (
              <input
                id={`${id}-file-${index}`}
                type="file"
                accept="image/png,image/jpeg,image/webp,image/avif,image/bmp"
                aria-invalid={slot.error || undefined}
                onChange={(event) =>
                  slot.setFile(event.currentTarget.files?.[0])
                }
              />
            )}
            {slot.error && (
              <span role="alert">
                Could not open the {index === 0 ? "left" : "right"} screenshot.
              </span>
            )}
          </div>
        ))}
      </div>

      <div className="game-compare__toolbar">
        <fieldset className="game-compare__modes" aria-label="Comparison mode">
          {modes.map(([value, label]) => (
            <label key={value}>
              <input
                type="radio"
                name={`${id}-mode`}
                checked={mode === value}
                onChange={() => setMode(value)}
              />
              <span>{label}</span>
            </label>
          ))}
        </fieldset>
        <div className="game-compare__adjustment">
          <label htmlFor={`${id}-zoom`}>Zoom</label>
          <input
            id={`${id}-zoom`}
            type="range"
            min={100}
            max={300}
            step={25}
            disabled={!plan}
            value={zoom}
            onChange={(event) => setZoom(event.currentTarget.valueAsNumber)}
          />
          <span aria-hidden="true">{zoom}%</span>
        </div>
        {mode !== "side-by-side" && (
          <div className="game-compare__adjustment">
            <label htmlFor={`${id}-amount`}>
              {mode === "overlay" ? "Right image opacity" : "Divider position"}
            </label>
            <input
              ref={range}
              id={`${id}-amount`}
              type="range"
              min={0}
              max={100}
              disabled={!plan}
              value={mode === "overlay" ? opacity : wipe}
              onChange={(event) =>
                (mode === "overlay" ? setOpacity : setWipe)(
                  event.currentTarget.valueAsNumber,
                )
              }
            />
            <span aria-hidden="true">
              {mode === "overlay" ? opacity : wipe}%
            </span>
          </div>
        )}
      </div>

      <div
        className="game-compare__stage"
        tabIndex={plan && zoom > 100 ? 0 : undefined}
      >
        {plan && leftImage && rightImage ? (
          <div
            className="game-compare__composition"
            data-slider={slider || undefined}
            style={{
              aspectRatio: `${plan.width} / ${plan.height}`,
              width: `min(${zoom}%, ${(plan.width / plan.height) * 0.58 * zoom}vh)`,
              marginInline: "auto",
            }}
            onPointerDown={
              slider
                ? (event) => {
                    if (!event.isPrimary || event.button !== 0) return;
                    event.currentTarget.setPointerCapture(event.pointerId);
                    range.current?.focus({ preventScroll: true });
                    moveDivider(event);
                  }
                : undefined
            }
            onPointerMove={
              slider
                ? (event) => {
                    if (event.currentTarget.hasPointerCapture(event.pointerId))
                      moveDivider(event);
                  }
                : undefined
            }
          >
            <img
              src={leftImage.src}
              alt={before.label || "Left screenshot"}
              draggable={false}
              style={placedImage(
                plan.left,
                plan,
                0,
                plan.divider ?? plan.width,
              )}
            />
            <img
              src={rightImage.src}
              alt={after.label || "Right screenshot"}
              draggable={false}
              style={{
                ...placedImage(plan.right, plan, plan.divider ?? 0),
                opacity: plan.rightOpacity,
              }}
            />
            {divider !== undefined && (
              <span
                className="game-compare__divider"
                aria-hidden="true"
                style={{ left: divider }}
              />
            )}
          </div>
        ) : (
          <div className="game-compare__empty">
            {single && (
              <img
                src={single.src}
                alt={leftImage ? "Left screenshot" : "Right screenshot"}
              />
            )}
            <p role="status">
              {loading
                ? "Opening screenshot…"
                : single
                  ? "Choose a second screenshot to compare."
                  : "Choose two screenshots to compare."}
            </p>
          </div>
        )}
      </div>
      {outputError && (
        <p className="game-compare__error" role="alert">
          {outputError}
        </p>
      )}
    </section>
  );
}
