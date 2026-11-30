import { useEffect, useState } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { CloudPanel, type ComparisonShareSources } from "./CloudPanel";
import { GameCompare } from "./gaming";
import type { Language } from "./i18n";
import { pngPreview } from "./preview";
import type { Capture } from "./useDesktop";

const messages = {
  en: {
    back: "Back to workspace",
    left: "Left source",
    right: "Right source",
    localFile: "Choose a file instead",
    opening: "Opening library capture…",
    readFailed: "Could not open this capture. Choose another source.",
    saved: "Comparison saved.",
    publish: "Publish flattened PNG",
    interactive: "Share interactive comparison",
    closePublishing: "Close publishing",
    publishing: "Saving to library…",
    publishFailed: "Could not save the comparison for publication.",
  },
  ru: {
    back: "Вернуться в рабочую область",
    left: "Левый снимок",
    right: "Правый снимок",
    localFile: "Выбрать файл",
    opening: "Открытие снимка из библиотеки…",
    readFailed: "Не удалось открыть снимок. Выберите другой источник.",
    saved: "Сравнение сохранено.",
    publish: "Опубликовать сводный PNG",
    interactive: "Поделиться интерактивным сравнением",
    closePublishing: "Закрыть публикацию",
    publishing: "Сохранение в библиотеку…",
    publishFailed: "Не удалось сохранить сравнение для публикации.",
  },
};

type LibraryImage = { id: string; url: string | null };

function useLibraryImage(id: string | undefined) {
  const [image, setImage] = useState<LibraryImage>();
  useEffect(() => {
    if (!id) return;
    let current = true;
    let url: string | undefined;
    async function load(captureId: string) {
      try {
        const bytes = await invoke<ArrayBuffer | number[]>("read_capture", {
          id: captureId,
        });
        if (!current) return;
        url = URL.createObjectURL(pngPreview(bytes));
        setImage({ id: captureId, url });
      } catch {
        if (current) setImage({ id: captureId, url: null });
      }
    }
    void load(id);
    return () => {
      current = false;
      if (url) URL.revokeObjectURL(url);
      setImage((image) => (image?.id === id ? undefined : image));
    };
  }, [id]);
  return image?.id === id ? image : undefined;
}

export function GameCompareWorkspace({
  captures,
  language,
  onClose,
  onPublish,
}: {
  captures: readonly Capture[];
  language: Language;
  onClose: () => void;
  onPublish: (id: string) => void;
}) {
  const text = messages[language];
  const native = isTauri();
  const [leftId, setLeftId] = useState("");
  const [rightId, setRightId] = useState("");
  const [saved, setSaved] = useState(false);
  const [sharing, setSharing] = useState<ComparisonShareSources>();
  const left = native ? captures.find(({ id }) => id === leftId) : undefined;
  const right = native ? captures.find(({ id }) => id === rightId) : undefined;
  const leftImage = useLibraryImage(left?.id);
  const rightImage = useLibraryImage(right?.id);
  const dates = new Intl.DateTimeFormat(language, {
    dateStyle: "medium",
    timeStyle: "short",
  });

  function label(capture: Capture) {
    const date = dates.format(capture.createdAtMs);
    return capture.name || `${date} · ${capture.width} × ${capture.height}`;
  }

  async function exportComparison(png: Blob) {
    setSaved(false);
    const exported = await invoke<boolean>(
      "save_native_export",
      await png.arrayBuffer(),
      { headers: { "x-shotbeam-format": "png" } },
    );
    setSaved(exported);
  }

  async function preparePublication(png: Blob) {
    const capture = await invoke<Capture>(
      "save_edited_capture",
      await png.arrayBuffer(),
      { headers: { "x-shotbeam-format": "png" } },
    );
    onPublish(capture.id);
  }

  return (
    <main className="workspace">
      <div className="library-actions">
        <button type="button" className="quiet-button" onClick={onClose}>
          {text.back}
        </button>
      </div>
      {native && captures.length > 0 && (
        <div className="capture-options">
          {(
            [
              {
                label: text.left,
                capture: left,
                image: leftImage,
                setId: setLeftId,
              },
              {
                label: text.right,
                capture: right,
                image: rightImage,
                setId: setRightId,
              },
            ] as const
          ).map((slot) => (
            <div key={slot.label} className="capture-options">
              <label>
                {slot.label}
                <select
                  value={slot.capture?.id ?? ""}
                  onChange={(event) => {
                    setSaved(false);
                    slot.setId(event.target.value);
                  }}
                >
                  <option value="">{text.localFile}</option>
                  {captures.map((capture) => (
                    <option key={capture.id} value={capture.id}>
                      {label(capture)}
                    </option>
                  ))}
                </select>
              </label>
              {slot.capture && !slot.image && (
                <span role="status">{text.opening}</span>
              )}
              {slot.image?.url === null && (
                <span role="alert">{text.readFailed}</span>
              )}
            </div>
          ))}
        </div>
      )}
      <div
        hidden={Boolean(
          (left && !leftImage?.url) || (right && !rightImage?.url),
        )}
      >
        <GameCompare
          left={
            left && leftImage?.url
              ? { url: leftImage.url, label: label(left) }
              : undefined
          }
          right={
            right && rightImage?.url
              ? { url: rightImage.url, label: label(right) }
              : undefined
          }
          onExport={native ? exportComparison : undefined}
          interactiveShare={
            left && right && left.id !== right.id
              ? {
                  label: text.interactive,
                  open: () =>
                    setSharing([
                      { id: left.id, label: label(left) },
                      { id: right.id, label: label(right) },
                    ]),
                }
              : undefined
          }
          publication={
            native
              ? {
                  label: text.publish,
                  pendingLabel: text.publishing,
                  errorMessage: text.publishFailed,
                  open: preparePublication,
                }
              : undefined
          }
        />
      </div>
      {saved && <p role="status">{text.saved}</p>}
      {sharing && (
        <CloudPanel
          language={language}
          initialOpen
          comparison={sharing}
          dismiss={{
            label: text.closePublishing,
            close: () => setSharing(undefined),
          }}
        />
      )}
    </main>
  );
}
