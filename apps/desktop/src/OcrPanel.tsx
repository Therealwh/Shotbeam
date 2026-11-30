import { useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { encodeCanvas } from "./editor/canvas";
import type { Language } from "./i18n";

const messages = {
  en: {
    title: "Text recognition and redaction",
    selectCapture: "Select a screenshot and wait for its preview.",
    consent:
      "Allow Windows to recognize text in this screenshot on this device.",
    recognize: "Recognize text",
    recognizing: "Recognizing text…",
    recognizedText: "Recognized text",
    copyText: "Copy selected or all text",
    copying: "Copying text…",
    copied: "Text copied.",
    copyFailed: "Could not copy the text.",
    noText: "No text recognized.",
    index: "Save text for local search",
    indexing: "Saving text locally…",
    indexed: "Text saved to local search.",
    indexFailed: "Could not save the text for local search.",
    suggestions: "Suggested masks",
    review:
      "Check each mask you want to apply. Review the full screenshot for sensitive content OCR may have missed.",
    noSuggestions:
      "No masks suggested. Review the screenshot for sensitive content.",
    preview: "Screenshot with suggested masks",
    save: "Save redacted PNG",
    saving: "Saving redacted PNG…",
    saved: "Redacted PNG saved.",
    saveFailed:
      "Could not save the redacted PNG. Check the preview and try again.",
    consentRequired: "Allow text recognition for this screenshot first.",
    unsupportedPlatform: "Local text recognition requires Windows.",
    languageUnavailable:
      "Install a Windows OCR language pack for your preferred language.",
    imageTooLarge: "This screenshot is too large for text recognition.",
    captureUnavailable:
      "Could not read this screenshot from the local library.",
    busy: "Text recognition is already running. Try again shortly.",
    timeout: "Text recognition took too long.",
    recognitionFailed: "Could not recognize text in this screenshot.",
    kinds: {
      password: "Password",
      paymentCard: "Payment card",
      email: "Email address",
      ipAddress: "IP address",
      phone: "Phone number",
      identifier: "Identifier",
      other: "Sensitive information",
    },
  },
  ru: {
    title: "Распознавание текста и скрытие данных",
    selectCapture: "Выберите снимок и дождитесь его загрузки.",
    consent:
      "Разрешить Windows распознать текст на этом снимке на текущем устройстве.",
    recognize: "Распознать текст",
    recognizing: "Распознаём текст…",
    recognizedText: "Распознанный текст",
    copyText: "Копировать выделение или весь текст",
    copying: "Копируем текст…",
    copied: "Текст скопирован.",
    copyFailed: "Не удалось скопировать текст.",
    noText: "Текст не найден.",
    index: "Сохранить текст для локального поиска",
    indexing: "Сохраняем текст локально…",
    indexed: "Текст добавлен в локальный поиск.",
    indexFailed: "Не удалось сохранить текст для поиска.",
    suggestions: "Предложенные маски",
    review:
      "Отметьте маски, которые нужно применить. Проверьте весь снимок: распознавание могло пропустить конфиденциальные данные.",
    noSuggestions:
      "Масок нет. Проверьте, есть ли на снимке конфиденциальные данные.",
    preview: "Снимок с предложенными масками",
    save: "Сохранить PNG с масками",
    saving: "Сохраняем PNG с масками…",
    saved: "PNG с масками сохранён.",
    saveFailed:
      "Не удалось сохранить PNG с масками. Проверьте снимок и повторите попытку.",
    consentRequired: "Сначала разрешите распознавание текста на этом снимке.",
    unsupportedPlatform:
      "Для локального распознавания текста требуется Windows.",
    languageUnavailable:
      "Установите в Windows пакет распознавания текста для нужного языка.",
    imageTooLarge: "Снимок слишком велик для распознавания текста.",
    captureUnavailable: "Не удалось прочитать снимок из локальной библиотеки.",
    busy: "Распознавание уже выполняется. Повторите попытку чуть позже.",
    timeout: "Время ожидания распознавания истекло.",
    recognitionFailed: "Не удалось распознать текст на этом снимке.",
    kinds: {
      password: "Пароль",
      paymentCard: "Платёжная карта",
      email: "Электронная почта",
      ipAddress: "IP-адрес",
      phone: "Номер телефона",
      identifier: "Идентификатор",
      other: "Конфиденциальные данные",
    },
  },
};

type OcrError =
  | "consentRequired"
  | "unsupportedPlatform"
  | "languageUnavailable"
  | "imageTooLarge"
  | "captureUnavailable"
  | "busy"
  | "timeout"
  | "recognitionFailed";

type Bounds = { left: number; top: number; right: number; bottom: number };
type Suggestion = {
  kind: keyof (typeof messages)["en"]["kinds"];
  bounds: Bounds;
};
type CaptureRecognition = {
  width: number;
  height: number;
  language: string;
  text: string;
  suggestions: Suggestion[];
};

type OcrPanelProps = {
  id?: string;
  /** Caller-owned blob URL of the original PNG for this capture ID. */
  previewUrl?: string;
  language: Language;
};

export function OcrPanel({ id, previewUrl, language }: OcrPanelProps) {
  const copy = messages[language];
  return (
    <details className="cloud-panel">
      <summary>{copy.title}</summary>
      {id && previewUrl?.startsWith("blob:") ? (
        <CaptureOcr
          key={`${id}/${previewUrl}`}
          id={id}
          previewUrl={previewUrl}
          language={language}
        />
      ) : (
        <p>{copy.selectCapture}</p>
      )}
    </details>
  );
}

function CaptureOcr({ id, previewUrl, language }: Required<OcrPanelProps>) {
  const copy = messages[language];
  const [consent, setConsent] = useState(false);
  const [result, setResult] = useState<CaptureRecognition>();
  const [approved, setApproved] = useState<Set<number>>(() => new Set());
  const [pending, setPending] = useState<
    "recognizing" | "saving" | "indexing" | "copying"
  >();
  const [notice, setNotice] = useState<
    | OcrError
    | "saved"
    | "saveFailed"
    | "indexed"
    | "indexFailed"
    | "copied"
    | "copyFailed"
  >();
  const preview = useRef<HTMLImageElement>(null);
  const recognizedText = useRef<HTMLTextAreaElement>(null);
  const active = useRef(false);

  useLayoutEffect(() => {
    active.current = true;
    return () => {
      active.current = false;
    };
  }, []);

  async function recognize() {
    if (!consent || pending) return;
    setPending("recognizing");
    setNotice(undefined);
    setResult(undefined);
    setApproved(new Set());
    try {
      const recognized = await invoke<CaptureRecognition>("recognize_capture", {
        id,
        consent,
        language: null,
      });
      if (active.current) setResult(recognized);
    } catch (error) {
      if (active.current) setNotice(recognitionError(error));
    } finally {
      if (active.current) setPending(undefined);
    }
  }

  async function save() {
    const image = preview.current;
    if (!consent || pending || !result || !image || !approved.size) return;
    setPending("saving");
    setNotice(undefined);
    try {
      const masks = result.suggestions.filter((_, index) =>
        approved.has(index),
      );
      const blob = await redact(image, result, masks);
      const bytes = await blob.arrayBuffer();
      if (!active.current) return;
      const saved = await invoke<boolean>("save_native_export", bytes, {
        headers: { "x-shotbeam-format": "png" },
      });
      if (active.current && saved) setNotice("saved");
    } catch {
      if (active.current) setNotice("saveFailed");
    } finally {
      if (active.current) setPending(undefined);
    }
  }

  async function copyText() {
    const field = recognizedText.current;
    if (!consent || pending || !result?.text.trim() || !field) return;
    const { value, selectionStart, selectionEnd } = field;
    const text =
      selectionStart === selectionEnd
        ? result.text
        : value.slice(selectionStart, selectionEnd);
    setPending("copying");
    setNotice(undefined);
    try {
      await invoke("copy_ocr_text", { text });
      if (active.current) setNotice("copied");
    } catch {
      if (active.current) setNotice("copyFailed");
    } finally {
      if (active.current) setPending(undefined);
    }
  }

  async function indexText() {
    if (!consent || !result?.text.trim() || pending) return;
    setPending("indexing");
    setNotice(undefined);
    try {
      await invoke("save_ocr_text", { id, text: result.text, consent: true });
      if (active.current) setNotice("indexed");
    } catch {
      if (active.current) setNotice("indexFailed");
    } finally {
      if (active.current) setPending(undefined);
    }
  }

  const status = pending ?? notice;
  return (
    <div className="library-editor">
      <div className="library-actions">
        <label>
          <input
            type="checkbox"
            checked={consent}
            disabled={!!pending}
            onChange={(event) => {
              setConsent(event.target.checked);
              if (!event.target.checked) {
                setResult(undefined);
                setNotice(undefined);
                setApproved(new Set());
              }
            }}
          />{" "}
          {copy.consent}
        </label>
        <button
          className="quiet-button"
          type="button"
          disabled={!consent || !!pending}
          onClick={() => void recognize()}
        >
          {copy.recognize}
        </button>
      </div>
      {result && (
        <>
          <label>
            {copy.recognizedText}
            <textarea
              ref={recognizedText}
              readOnly
              rows={5}
              lang={result.language}
              value={result.text || copy.noText}
            />
          </label>
          {result.text.trim() && (
            <div className="library-actions">
              <button
                className="quiet-button"
                type="button"
                disabled={!!pending}
                onClick={() => void copyText()}
              >
                {copy.copyText}
              </button>
              <button
                className="quiet-button"
                type="button"
                disabled={!!pending}
                onClick={() => void indexText()}
              >
                {copy.index}
              </button>
            </div>
          )}
          {result.suggestions.length ? (
            <>
              <fieldset disabled={!!pending}>
                <legend>{copy.suggestions}</legend>
                <p>{copy.review}</p>
                <div
                  style={{
                    position: "relative",
                    width: "fit-content",
                    maxWidth: "100%",
                  }}
                >
                  <img
                    ref={preview}
                    src={previewUrl}
                    alt={copy.preview}
                    style={{
                      display: "block",
                      maxWidth: "100%",
                      height: "auto",
                    }}
                  />
                  {result.suggestions.map(({ bounds }, index) => (
                    <span
                      key={index}
                      aria-hidden="true"
                      style={{
                        position: "absolute",
                        pointerEvents: "none",
                        left: `${(bounds.left / result.width) * 100}%`,
                        top: `${(bounds.top / result.height) * 100}%`,
                        width: `${((bounds.right - bounds.left) / result.width) * 100}%`,
                        height: `${((bounds.bottom - bounds.top) / result.height) * 100}%`,
                        outline: "1px solid white",
                        background: approved.has(index) ? "black" : "#0005",
                        color: "white",
                        fontSize: "12px",
                        lineHeight: 1,
                      }}
                    >
                      <span style={{ background: "black" }}>{index + 1}</span>
                    </span>
                  ))}
                </div>
                <div className="library-actions">
                  {result.suggestions.map(({ kind }, index) => (
                    <label key={index}>
                      <input
                        type="checkbox"
                        checked={approved.has(index)}
                        onChange={(event) => {
                          const checked = event.target.checked;
                          setApproved((previous) => {
                            const next = new Set(previous);
                            if (checked) next.add(index);
                            else next.delete(index);
                            return next;
                          });
                          setNotice(undefined);
                        }}
                      />{" "}
                      {index + 1}. {copy.kinds[kind]}
                    </label>
                  ))}
                </div>
              </fieldset>
              <button
                className="quiet-button"
                type="button"
                disabled={!approved.size || !!pending}
                onClick={() => void save()}
              >
                {copy.save}
              </button>
            </>
          ) : (
            <p>{copy.noSuggestions}</p>
          )}
        </>
      )}
      <div role="status">{status && copy[status]}</div>
    </div>
  );
}

function recognitionError(error: unknown): OcrError {
  switch (error) {
    case "consentRequired":
    case "unsupportedPlatform":
    case "languageUnavailable":
    case "imageTooLarge":
    case "captureUnavailable":
    case "busy":
    case "timeout":
      return error;
    default:
      return "recognitionFailed";
  }
}

async function redact(
  image: HTMLImageElement,
  { width, height }: CaptureRecognition,
  masks: Suggestion[],
) {
  await image.decode();
  if (
    image.naturalWidth !== width ||
    image.naturalHeight !== height ||
    !masks.length
  ) {
    throw new Error("Could not match mask coordinates to the capture preview");
  }
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  try {
    const context = canvas.getContext("2d");
    if (!context) throw new Error("Canvas is unavailable");
    context.drawImage(image, 0, 0);
    context.fillStyle = "#000";
    for (const {
      bounds: { left, top, right, bottom },
    } of masks) {
      if (
        ![left, top, right, bottom].every(Number.isInteger) ||
        left < 0 ||
        top < 0 ||
        right > width ||
        bottom > height ||
        right <= left ||
        bottom <= top
      ) {
        throw new Error("Mask is outside the capture preview");
      }
      context.fillRect(left, top, right - left, bottom - top);
    }
    return await encodeCanvas(canvas, "png");
  } finally {
    canvas.width = 0;
    canvas.height = 0;
  }
}
