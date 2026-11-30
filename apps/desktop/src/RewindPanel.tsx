import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Language } from "./i18n";
import { rewindFocusTarget, type RewindShortcut } from "./workspaceRequest";

const messages = {
  en: {
    title: "Frame Rewind",
    help: "Samples the primary display up to twice per second. Frames stay in memory for the selected duration (64 MiB max). Stopping clears unsaved frames. Saved frames go to your local Shotbeam library.",
    consent: "I agree to temporarily record my primary display.",
    duration: "Buffer duration",
    seconds: (value: number) => `${value} s`,
    invalidDuration: "Choose an available buffer duration.",
    start: "Start recording",
    stop: "Stop recording",
    starting: "Starting recording…",
    stopping: "Stopping recording…",
    recording: "Recording screen",
    inactive: "Recording is off.",
    waiting: "Waiting for a frame…",
    skipped: "Some frames exceeded the memory limit and were skipped.",
    frame: "Buffered frame",
    pickFrame: "Select a frame",
    saveSelected: "Save selected frame",
    saveLatest: "Save latest frame",
    saveVideo: "Save recent clip (MP4 or AVI)",
    videoSaved: "Video saved.",
    videoUnavailable: "Wait for at least two compatible frames.",
    videoSaveFailed:
      "Could not save the video. Choose a new MP4 or AVI filename.",
    saved: "Frame saved to your local library.",
    consentRequired: "Consent is required to start recording.",
    alreadyRunning: "Frame Rewind is already running.",
    indicatorUnavailable:
      "Recording requires the indicator to remain visible. Move any windows covering it, then try again.",
    captureUnavailable: "Frame Rewind is unavailable on this system.",
    captureFailed: "Could not record the primary display.",
    frameExpired:
      "That frame is no longer available. Select a recent frame and try again.",
    storageFailed: "Could not save the frame to the local library.",
    requestFailed: "The request failed. Try again.",
  },
  ru: {
    title: "Кадры экрана",
    help: "Снимки основного экрана делаются до двух раз в секунду. Кадры хранятся в памяти выбранное время (не более 64 МиБ). При остановке несохранённые кадры удаляются. Сохранённые кадры попадают в локальную библиотеку Shotbeam.",
    consent: "Я согласен на временную запись основного экрана.",
    duration: "Длительность буфера",
    seconds: (value: number) => `${value} с`,
    invalidDuration: "Выберите доступную длительность буфера.",
    start: "Начать запись",
    stop: "Остановить запись",
    starting: "Запуск записи…",
    stopping: "Остановка записи…",
    recording: "Идёт запись экрана",
    inactive: "Запись выключена.",
    waiting: "Ожидание первого кадра…",
    skipped: "Некоторые кадры превысили лимит памяти и были пропущены.",
    frame: "Кадр из памяти",
    pickFrame: "Выберите кадр",
    saveSelected: "Сохранить выбранный кадр",
    saveLatest: "Сохранить последний кадр",
    saveVideo: "Сохранить последние секунды (MP4 или AVI)",
    videoSaved: "Видео сохранено.",
    videoUnavailable: "Дождитесь хотя бы двух кадров одинакового размера.",
    videoSaveFailed:
      "Не удалось сохранить видео. Выберите новое имя файла MP4 или AVI.",
    saved: "Кадр сохранён в локальной библиотеке.",
    consentRequired: "Для начала записи нужно ваше согласие.",
    alreadyRunning: "Запись экрана уже идёт.",
    indicatorUnavailable:
      "Индикатор записи должен быть виден. Уберите перекрывающие его окна и попробуйте снова.",
    captureUnavailable: "Запись кадров недоступна в этой системе.",
    captureFailed: "Не удалось записать основной экран.",
    frameExpired:
      "Этот кадр больше недоступен. Выберите более свежий кадр и попробуйте снова.",
    storageFailed: "Не удалось сохранить кадр в локальной библиотеке.",
    requestFailed: "Запрос не выполнен. Попробуйте снова.",
  },
};

const errorCodes = [
  "consentRequired",
  "alreadyRunning",
  "indicatorUnavailable",
  "captureUnavailable",
  "captureFailed",
  "frameExpired",
  "invalidDuration",
  "storageFailed",
  "videoUnavailable",
  "videoSaveFailed",
  "requestFailed",
] as const;
type ErrorCode = (typeof errorCodes)[number];

function errorCode(error: unknown): ErrorCode {
  return errorCodes.find((code) => code === error) ?? "requestFailed";
}

interface Frame {
  id: string;
  capturedAtMs: number;
  width: number;
  height: number;
}

interface Status {
  active: boolean;
  pending: boolean;
  frames: Frame[];
  oversizedFrames: number;
  error: ErrorCode | null;
}

const durations = [5, 15, 30, 60];
const durationKey = "shotbeam.rewindDuration";

export function useRewindDuration() {
  const [duration, setDuration] = useState(() => {
    try {
      const value = Number(localStorage.getItem(durationKey));
      if (durations.includes(value)) return value;
    } catch {
      // Use the default when preference storage is unavailable.
    }
    return 15;
  });

  function saveDuration(value: number) {
    if (!durations.includes(value)) return;
    setDuration(value);
    try {
      localStorage.setItem(durationKey, String(value));
    } catch {
      // The current window still honors the preference.
    }
  }

  return [duration, saveDuration] as const;
}

export function RewindDuration({
  language,
  value,
  disabled,
  onChange,
}: {
  language: Language;
  value: number;
  disabled?: boolean;
  onChange: (seconds: number) => void;
}) {
  const text = messages[language];
  return (
    <label>
      {text.duration}
      <select
        value={value}
        disabled={disabled}
        onChange={(event) => onChange(Number(event.currentTarget.value))}
      >
        {durations.map((seconds) => (
          <option value={seconds} key={seconds}>
            {text.seconds(seconds)}
          </option>
        ))}
      </select>
    </label>
  );
}

export function RewindPanel({
  language,
  shortcut,
  onShortcutHandled,
  durationSeconds,
  onDurationChange,
}: {
  language: Language;
  shortcut?: RewindShortcut;
  onShortcutHandled: () => void;
  durationSeconds: number;
  onDurationChange: (seconds: number) => void;
}) {
  const text = messages[language];
  const [consent, setConsent] = useState(false);
  const [status, setStatus] = useState<Status>();
  const [selection, setSelection] = useState("");
  const [working, setWorking] = useState<"start" | "save">();
  const [stopping, setStopping] = useState(false);
  const [notice, setNotice] = useState<"saved" | "videoSaved" | ErrorCode>();
  const [statusFailed, setStatusFailed] = useState(false);
  const active = status?.active ?? false;
  const inSession = active || !!status?.pending;
  const frames = active ? (status?.frames ?? []) : [];
  const selectedFrame = frames.find((frame) => frame.id === selection);
  const success = notice === "saved" || notice === "videoSaved";
  const error = success ? status?.error : (notice ?? status?.error);
  const heading = useRef<HTMLHeadingElement>(null);
  const consentControl = useRef<HTMLInputElement>(null);
  const saveClip = useRef<HTMLButtonElement>(null);
  const canConsent = !working && !stopping && !!status && !statusFailed;
  const canSaveClip = active && frames.length >= 2 && !working && !stopping;
  const target =
    shortcut &&
    rewindFocusTarget(shortcut, { inSession, canConsent, canSaveClip });
  const awaitingStatus = !status && !statusFailed;

  useEffect(() => {
    if (!target || awaitingStatus) return;
    // A shortcut only navigates. Recording and export still require their own controls.
    const control = { consent: consentControl, saveClip, heading }[target];
    (control.current ?? heading.current)?.focus();
    onShortcutHandled();
  }, [target, awaitingStatus, onShortcutHandled]);

  useEffect(() => {
    let disposed = false;
    let timer: number | undefined;
    async function poll() {
      try {
        const next = await invoke<Status>("rewind_status");
        if (!disposed) {
          setStatus(next);
          setStatusFailed(false);
        }
      } catch {
        if (!disposed) setStatusFailed(true);
      } finally {
        if (!disposed) timer = window.setTimeout(() => void poll(), 400);
      }
    }
    void poll();
    return () => {
      disposed = true;
      window.clearTimeout(timer);
    };
  }, []);

  async function start() {
    if (!consent || working || inSession || stopping) return;
    setConsent(false);
    setSelection("");
    setNotice(undefined);
    setWorking("start");
    try {
      await invoke("rewind_start", { consent, language, durationSeconds });
    } catch (reason) {
      if (reason !== "cancelled") setNotice(errorCode(reason));
    } finally {
      setWorking(undefined);
    }
  }

  async function stop() {
    setNotice(undefined);
    setStopping(true);
    try {
      await invoke("rewind_stop");
      setSelection("");
    } catch (reason) {
      setNotice(errorCode(reason));
    } finally {
      setStopping(false);
    }
  }

  async function save(frameId: string | null) {
    setNotice(undefined);
    setWorking("save");
    try {
      await invoke("rewind_save", { frameId });
      setNotice("saved");
    } catch (reason) {
      setNotice(errorCode(reason));
    } finally {
      setWorking(undefined);
    }
  }

  async function saveVideo() {
    setNotice(undefined);
    setWorking("save");
    try {
      if (await invoke<string | null>("rewind_save_video", { consent: true })) {
        setNotice("videoSaved");
      }
    } catch (reason) {
      setNotice(errorCode(reason));
    } finally {
      setWorking(undefined);
    }
  }

  const timeOptions = {
    hour: "numeric",
    minute: "2-digit",
    second: "2-digit",
    fractionalSecondDigits: 3,
  } as const;
  const formatTime = new Intl.DateTimeFormat(language, timeOptions);

  return (
    <section className="cloud-panel" aria-labelledby="rewind-title">
      <h2
        id="rewind-title"
        ref={heading}
        tabIndex={-1}
        style={{ marginTop: 0, fontSize: "1rem" }}
      >
        {text.title}
      </h2>
      <p id="rewind-help">{text.help}</p>
      {!inSession && (
        <div className="capture-options">
          <RewindDuration
            language={language}
            value={durationSeconds}
            disabled={!!working || stopping}
            onChange={onDurationChange}
          />
          <label>
            <input
              ref={consentControl}
              type="checkbox"
              checked={consent}
              disabled={!canConsent}
              onChange={(event) => setConsent(event.target.checked)}
              aria-describedby="rewind-help"
            />{" "}
            {text.consent}
          </label>
        </div>
      )}
      <div className="capture-options" style={{ marginTop: 12 }}>
        {inSession ? (
          <button
            type="button"
            className="quiet-button"
            disabled={stopping}
            onClick={() => void stop()}
          >
            {text.stop}
          </button>
        ) : (
          <button
            type="button"
            className="quiet-button"
            disabled={
              !consent || !!working || stopping || !status || statusFailed
            }
            onClick={() => void start()}
          >
            {text.start}
          </button>
        )}
        <span role="status">
          {stopping
            ? text.stopping
            : active
              ? text.recording
              : working === "start" || status?.pending
                ? text.starting
                : text.inactive}
        </span>
      </div>
      {active && (
        <div className="capture-options" style={{ marginTop: 12 }}>
          {frames.length === 0 && <span>{text.waiting}</span>}
          <label>
            {text.frame}
            <select
              value={selectedFrame?.id ?? ""}
              disabled={!frames.length || stopping}
              onChange={(event) => setSelection(event.target.value)}
            >
              <option value="">{text.pickFrame}</option>
              {frames
                .slice()
                .reverse()
                .map((frame) => (
                  <option key={frame.id} value={frame.id}>
                    {formatTime.format(frame.capturedAtMs)} · {frame.width} ×{" "}
                    {frame.height}
                  </option>
                ))}
            </select>
          </label>
          <button
            type="button"
            className="quiet-button"
            disabled={!frames.length || !!working || stopping}
            onClick={() => void save(null)}
          >
            {text.saveLatest}
          </button>
          <button
            type="button"
            className="quiet-button"
            ref={saveClip}
            disabled={!canSaveClip}
            onClick={() => void saveVideo()}
          >
            {text.saveVideo}
          </button>
          <button
            type="button"
            className="quiet-button"
            disabled={!selectedFrame || !!working || stopping}
            onClick={() => selectedFrame && void save(selectedFrame.id)}
          >
            {text.saveSelected}
          </button>
        </div>
      )}
      {!!status?.oversizedFrames && <p>{text.skipped}</p>}
      {success && <p role="status">{notice && text[notice]}</p>}
      {(error || statusFailed) && (
        <p role="alert">{text[error ?? "requestFailed"]}</p>
      )}
    </section>
  );
}

export function RewindIndicator() {
  const language =
    new URLSearchParams(window.location.search).get("language") === "ru"
      ? "ru"
      : "en";
  const text = messages[language];
  const [stopping, setStopping] = useState(false);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    document.documentElement.lang = language;
    let disposed = false;
    let timer: number | undefined;
    // Allow the window to paint before the first heartbeat. The backend also
    // verifies the native window before starting and before each sample.
    async function heartbeat() {
      if (disposed) return;
      try {
        if (document.visibilityState === "visible")
          await invoke("rewind_indicator_ready");
      } catch {
        // The backend stops recording when it no longer receives heartbeats.
      }
      if (!disposed) timer = window.setTimeout(() => void heartbeat(), 250);
    }
    let second = 0;
    const first = window.requestAnimationFrame(() => {
      second = window.requestAnimationFrame(() => void heartbeat());
    });
    return () => {
      disposed = true;
      window.cancelAnimationFrame(first);
      window.cancelAnimationFrame(second);
      window.clearTimeout(timer);
    };
  }, [language]);

  async function stop() {
    setStopping(true);
    setFailed(false);
    try {
      await invoke("rewind_stop");
    } catch {
      setStopping(false);
      setFailed(true);
    }
  }

  return (
    <main
      style={{
        display: "flex",
        alignItems: "center",
        justifyContent: "space-between",
        gap: 8,
        height: "100vh",
        padding: "8px 12px",
        background: "#691c30",
        color: "white",
        fontSize: 13,
        lineHeight: 1.25,
      }}
    >
      <strong role={failed ? "alert" : "status"}>
        {failed
          ? text.requestFailed
          : stopping
            ? text.stopping
            : text.recording}
      </strong>
      <button
        type="button"
        className="quiet-button"
        disabled={stopping}
        onClick={() => void stop()}
      >
        {text.stop}
      </button>
    </main>
  );
}
