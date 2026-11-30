import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { Language } from "./i18n";
import { pngPreview } from "./preview";
import type { Capture } from "./useDesktop";
import { ShelfDrag } from "./ShelfDrag";
import "./Shelf.css";

interface ShelfCapture {
  capture: Pick<Capture, "id" | "width" | "height">;
  language: Language;
  durationMs: number;
}

type Action =
  "open" | "copy" | "save" | "open_folder" | "publish" | "delete" | "dismiss";
type Feedback = "dragFailed" | "copied" | "exported" | `${Action}Failed`;

const messages = {
  en: {
    title: "Quick Shelf",
    saved: "Capture saved",
    open: "Open in editor",
    copy: "Copy image",
    save: "Save PNG",
    dismiss: "Dismiss Quick Shelf",
    preview: "Screenshot preview",
    noPreview: "Preview unavailable",
    copied: "Image copied",
    exported: "PNG saved",
    openFailed: "Couldn’t open the capture.",
    copyFailed: "Couldn’t copy the image.",
    folder: "Open folder",
    open_folderFailed: "Could not open the capture folder.",
    saveFailed: "Couldn’t save the PNG.",
    drag: "Drag PNG",
    dragFailed: "Could not drag the PNG.",
    publish: "Publish",
    delete: "Delete",
    cancel: "Cancel",
    confirmDelete: "Delete this local PNG and its project?",
    publishFailed: "Could not open publishing.",
    deleteFailed: "Could not delete the capture.",
    dismissFailed: "Couldn’t dismiss the shelf.",
  },
  ru: {
    title: "Быстрые действия",
    saved: "Снимок сохранён",
    open: "Открыть в редакторе",
    copy: "Копировать",
    save: "Сохранить PNG",
    dismiss: "Закрыть панель быстрых действий",
    preview: "Предпросмотр снимка",
    noPreview: "Нет предпросмотра",
    copied: "Снимок скопирован",
    exported: "PNG сохранён",
    openFailed: "Не удалось открыть снимок.",
    copyFailed: "Не удалось скопировать снимок.",
    folder: "Папка",
    open_folderFailed: "Не удалось открыть папку снимков.",
    saveFailed: "Не удалось сохранить PNG.",
    drag: "Перетащить PNG",
    dragFailed: "Не удалось перетащить PNG.",
    publish: "Публикация",
    delete: "Удалить",
    cancel: "Отмена",
    confirmDelete: "Удалить локальный PNG и его проект?",
    publishFailed: "Не удалось открыть публикацию.",
    deleteFailed: "Не удалось удалить снимок.",
    dismissFailed: "Не удалось закрыть панель.",
  },
};

export default function Shelf() {
  const [item, setItem] = useState<ShelfCapture | null>(null);

  useEffect(() => {
    let active = true;
    let receivedUpdate = false;
    let stop: UnlistenFn | undefined;
    void listen<ShelfCapture | null>(
      "quick-shelf-updated",
      ({ payload }) => {
        if (!active) return;
        receivedUpdate = true;
        setItem(payload);
      },
      { target: { kind: "WebviewWindow", label: "quick-shelf" } },
    )
      .then(async (unlisten) => {
        if (!active) {
          unlisten();
          return;
        }
        stop = unlisten;
        const snapshot = await invoke<ShelfCapture | null>("quick_shelf_get");
        if (active && !receivedUpdate) setItem(snapshot);
      })
      .catch((error: unknown) =>
        console.error("Quick Shelf initialization failed", error),
      );
    return () => {
      active = false;
      stop?.();
    };
  }, []);

  return item && <CaptureCard key={item.capture.id} item={item} />;
}

function CaptureCard({ item }: { item: ShelfCapture }) {
  const { capture, language, durationMs } = item;
  const text = messages[language];
  const [preview, setPreview] = useState<string | null>();
  const [pending, setPending] = useState<Action>();
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [feedback, setFeedback] = useState<Feedback>();
  const [ready, setReady] = useState(false);

  useEffect(() => {
    document.documentElement.lang = language;
  }, [language]);

  useEffect(() => {
    let active = true;
    let url: string | undefined;
    void invoke<ArrayBuffer | number[]>("quick_shelf_preview", {
      id: capture.id,
    }).then(
      (image) => {
        if (!active) return;
        url = URL.createObjectURL(pngPreview(image));
        setPreview(url);
      },
      () => {
        if (active) setPreview(null);
      },
    );
    return () => {
      active = false;
      if (url) URL.revokeObjectURL(url);
    };
  }, [capture.id]);

  useEffect(() => {
    if (preview === undefined) return;
    let active = true;
    void invoke("quick_shelf_ready", { id: capture.id }).then(
      () => {
        if (active) setReady(true);
      },
      (error: unknown) => {
        if (error !== "superseded")
          console.error("Could not show Quick Shelf", error);
      },
    );
    return () => {
      active = false;
    };
  }, [capture.id, preview]);

  useEffect(() => {
    if (!ready || durationMs === 0 || pending || dragging || confirmDelete)
      return;
    const timeout = window.setTimeout(() => {
      void invoke("quick_shelf_dismiss", { id: capture.id }).catch(
        (error: unknown) => {
          if (error !== "superseded") setFeedback("dismissFailed");
        },
      );
    }, durationMs);
    return () => window.clearTimeout(timeout);
  }, [capture.id, durationMs, pending, ready, dragging, confirmDelete]);

  async function run(action: Action) {
    setPending(action);
    setFeedback(undefined);
    try {
      if (action === "save") {
        if (await invoke<boolean>("quick_shelf_save", { id: capture.id })) {
          setFeedback("exported");
        }
      } else if (action === "publish") {
        await invoke("quick_shelf_open", { id: capture.id, publishing: true });
      } else {
        await invoke<void>(`quick_shelf_${action}`, { id: capture.id });
        if (action === "copy") setFeedback("copied");
      }
    } catch (error) {
      if (error !== "superseded") setFeedback(`${action}Failed`);
    } finally {
      setPending(undefined);
    }
  }

  return (
    <main className="quick-shelf" aria-labelledby="quick-shelf-title">
      <header className="quick-shelf__header">
        <h1 id="quick-shelf-title">{text.title}</h1>
        <button
          className="quick-shelf__dismiss"
          type="button"
          title={text.dismiss}
          aria-label={text.dismiss}
          disabled={pending !== undefined || dragging}
          onClick={() => void run("dismiss")}
        >
          <span aria-hidden="true">×</span>
        </button>
      </header>
      <div className="quick-shelf__preview" aria-busy={preview === undefined}>
        {preview ? (
          <img src={preview} alt={text.preview} draggable={false} />
        ) : preview === null ? (
          <span>{text.noPreview}</span>
        ) : null}
        {preview && (
          <ShelfDrag
            id={capture.id}
            label={text.drag}
            disabled={pending !== undefined}
            onDraggingChange={setDragging}
            onError={() => setFeedback("dragFailed")}
          />
        )}
      </div>
      <div className="quick-shelf__summary">
        <span
          className={
            feedback?.endsWith("Failed") ? "quick-shelf__error" : undefined
          }
          role="status"
        >
          {feedback ? text[feedback] : text.saved}
        </span>
        <span>
          {capture.width} × {capture.height}
        </span>
      </div>
      {confirmDelete ? (
        <footer className="quick-shelf__confirm">
          <span role="alert">{text.confirmDelete}</span>
          <button
            type="button"
            disabled={pending !== undefined}
            onClick={() => setConfirmDelete(false)}
          >
            {text.cancel}
          </button>
          <button
            type="button"
            disabled={pending !== undefined}
            onClick={() => void run("delete")}
          >
            {text.delete}
          </button>
        </footer>
      ) : (
        <footer className="quick-shelf__actions">
          <button
            className="quick-shelf__open"
            type="button"
            disabled={pending !== undefined || dragging}
            onClick={() => void run("open")}
          >
            {text.open}
          </button>
          <button
            type="button"
            disabled={pending !== undefined || dragging}
            onClick={() => void run("copy")}
          >
            {text.copy}
          </button>
          <button
            type="button"
            disabled={pending !== undefined || dragging}
            onClick={() => void run("save")}
          >
            {text.save}
          </button>
          <button
            type="button"
            disabled={pending !== undefined || dragging}
            onClick={() => void run("open_folder")}
          >
            {text.folder}
          </button>
          <button
            type="button"
            disabled={pending !== undefined || dragging}
            onClick={() => void run("publish")}
          >
            {text.publish}
          </button>
          <button
            type="button"
            disabled={pending !== undefined || dragging}
            onClick={() => setConfirmDelete(true)}
          >
            {text.delete}
          </button>
        </footer>
      )}
    </main>
  );
}
