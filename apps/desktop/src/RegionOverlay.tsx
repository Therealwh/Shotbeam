import { useEffect, useRef, useState, type PointerEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { errorMessage, type Language } from "./i18n";
import { pngPreview } from "./preview";
import "./RegionOverlay.css";

interface Point {
  x: number;
  y: number;
}

interface Drag {
  start: Point;
  end: Point;
}

const labels = {
  en: {
    help: "Drag to select an area. Enter to save. Esc to cancel.",
    save: "Save region",
    cancel: "Cancel",
  },
  ru: {
    help: "Выделите область мышью. Enter — сохранить, Esc — отменить.",
    save: "Сохранить область",
    cancel: "Отмена",
  },
};

export function RegionOverlay() {
  const [image, setImage] = useState<string>();
  const [language, setLanguage] = useState<Language>("en");
  const [drag, setDrag] = useState<Drag>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>();
  const activePointer = useRef<number | null>(null);
  const ready = useRef(false);
  const surface = useRef<HTMLDivElement>(null);
  const text = labels[language];
  const left = drag ? Math.min(drag.start.x, drag.end.x) : 0;
  const top = drag ? Math.min(drag.start.y, drag.end.y) : 0;
  const width = drag ? Math.abs(drag.start.x - drag.end.x) : 0;
  const height = drag ? Math.abs(drag.start.y - drag.end.y) : 0;

  useEffect(() => {
    let disposed = false;
    let url: string | undefined;
    Promise.all([
      invoke<{ language: Language }>("region_info"),
      invoke<ArrayBuffer | number[]>("region_frame"),
    ]).then(
      ([info, bytes]) => {
        if (disposed) return;
        url = URL.createObjectURL(pngPreview(bytes));
        setLanguage(info.language);
        setImage(url);
      },
      () => {
        if (!disposed) void cancel();
      },
    );
    return () => {
      disposed = true;
      if (url) URL.revokeObjectURL(url);
    };
  }, []);

  async function cancel() {
    await invoke("cancel_region").catch(() => undefined);
  }

  async function commit() {
    if (
      !drag ||
      width === 0 ||
      height === 0 ||
      busy ||
      activePointer.current !== null
    )
      return;
    setBusy(true);
    try {
      await invoke("commit_region", {
        drag: {
          x1: drag.start.x,
          y1: drag.start.y,
          x2: drag.end.x,
          y2: drag.end.y,
        },
      });
    } catch (reason) {
      setError(reason);
      setBusy(false);
    }
  }

  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape") {
        event.preventDefault();
        void cancel();
      } else if (event.key === "Enter" && event.target === surface.current) {
        event.preventDefault();
        void commit();
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  function point(event: PointerEvent): Point {
    const bounds = surface.current!.getBoundingClientRect();
    return {
      x: Math.min(1, Math.max(0, (event.clientX - bounds.left) / bounds.width)),
      y: Math.min(1, Math.max(0, (event.clientY - bounds.top) / bounds.height)),
    };
  }

  return (
    <main
      ref={surface}
      tabIndex={0}
      lang={language}
      aria-label={text.help}
      className="region-overlay"
      onPointerDown={(event) => {
        if (event.target instanceof Element && event.target.closest("button"))
          return;
        if (event.button !== 0 || activePointer.current !== null || busy)
          return;
        activePointer.current = event.pointerId;
        event.currentTarget.focus();
        event.currentTarget.setPointerCapture(event.pointerId);
        const start = point(event);
        setError(undefined);
        setDrag({ start, end: start });
      }}
      onPointerMove={(event) => {
        if (activePointer.current !== event.pointerId) return;
        const end = point(event);
        setDrag((previous) => previous && { ...previous, end });
      }}
      onPointerUp={(event) => {
        if (activePointer.current !== event.pointerId) return;
        const end = point(event);
        activePointer.current = null;
        setDrag((previous) => previous && { ...previous, end });
      }}
      onLostPointerCapture={() => {
        if (activePointer.current === null) return;
        activePointer.current = null;
        setDrag(undefined);
      }}
    >
      {image && (
        <img
          className="region-image"
          src={image}
          alt=""
          draggable={false}
          onError={() => void cancel()}
          onLoad={() => {
            if (ready.current) return;
            ready.current = true;
            void invoke("region_ready").then(
              () => surface.current?.focus(),
              () => cancel(),
            );
          }}
        />
      )}
      {drag && width > 0 && height > 0 ? (
        <div
          className="region-selection"
          style={{
            left: `${left * 100}%`,
            top: `${top * 100}%`,
            width: `${width * 100}%`,
            height: `${height * 100}%`,
          }}
        />
      ) : (
        <div className="region-dim" />
      )}
      <div className="region-tools">
        <span role="status">
          {error ? errorMessage(language, error) : text.help}
        </span>
        <button
          disabled={busy || width === 0 || height === 0}
          onClick={() => void commit()}
        >
          {text.save}
        </button>
        <button onClick={() => void cancel()}>{text.cancel}</button>
      </div>
    </main>
  );
}
