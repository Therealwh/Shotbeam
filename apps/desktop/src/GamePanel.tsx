import { useEffect, useState } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Language } from "./i18n";

interface GameRule {
  name: string;
  executable: string;
}

interface GameSession {
  gameId: string;
  startedAtMs: number;
  endedAtMs: number | null;
  screenshotCount: number;
}

interface GameStatus {
  supported: boolean;
  enabled: boolean;
  rule: GameRule | null;
  active: GameSession | null;
  history: GameSession[];
  persistenceAvailable: boolean;
}

const messages = {
  en: {
    title: "Game Mode",
    loading: "Loading game status…",
    unsupported: "Game tracking is available in the Windows desktop app.",
    privacy:
      "While enabled, Shotbeam checks only the foreground process. The rule and up to 50 finished sessions stay on this device. Tracking starts off each time Shotbeam launches.",
    name: "Game name",
    executable: "Executable name or full path",
    example: "Game.exe",
    enable: "Start tracking",
    disable: "Stop tracking",
    refresh: "Refresh status",
    disabled: "Tracking is off.",
    waiting: "Waiting for the configured game to be in the foreground.",
    captureCount: "Screenshots",
    since: "Started",
    history: "Recent sessions",
    empty: "No finished sessions yet.",
    invalid: "Enter a game name and the exact executable name or full path.",
    failed: "Could not update game tracking. Try refreshing the status.",
    persistence:
      "Could not save game data locally. Changes may be lost on exit.",
  },
  ru: {
    title: "Игровой режим",
    loading: "Загрузка состояния игрового режима…",
    unsupported: "Отслеживание игр доступно в приложении для Windows.",
    privacy:
      "Когда режим включён, Shotbeam проверяет только процесс активного окна. Правило и до 50 завершённых сессий хранятся на этом устройстве. При каждом запуске Shotbeam отслеживание выключено.",
    name: "Название игры",
    executable: "Имя или полный путь исполняемого файла",
    example: "Game.exe",
    enable: "Начать отслеживание",
    disable: "Остановить отслеживание",
    refresh: "Обновить состояние",
    disabled: "Отслеживание выключено.",
    waiting: "Ожидание активного окна указанной игры.",
    captureCount: "Снимки",
    since: "Начало",
    history: "Недавние сессии",
    empty: "Завершённых сессий пока нет.",
    invalid:
      "Введите название игры и точное имя или полный путь исполняемого файла.",
    failed: "Не удалось обновить игровой режим. Попробуйте обновить состояние.",
    persistence:
      "Не удалось сохранить игровые данные на устройстве. Изменения могут быть потеряны при выходе.",
  },
};

export function GamePanel({
  language,
  visible = true,
}: {
  language: Language;
  visible?: boolean;
}) {
  const text = messages[language];
  const native = isTauri();
  const [open, setOpen] = useState(false);
  const [status, setStatus] = useState<GameStatus>();
  const [draft, setDraft] = useState<GameRule>();
  const [busy, setBusy] = useState(false);
  const [trackingRevision, setTrackingRevision] = useState(0);
  const [error, setError] = useState<"invalid" | "failed">();
  const active = status?.active;
  const enabled = status?.enabled ?? false;
  const rule = draft ?? status?.rule;
  const dates = new Intl.DateTimeFormat(language, {
    dateStyle: "medium",
    timeStyle: "medium",
  });
  const numbers = new Intl.NumberFormat(language);

  useEffect(() => {
    if (!native || !open || !visible) return;
    let current = true;
    const subscription = listen(
      "game-tracking-changed",
      () => {
        if (current) setTrackingRevision((revision) => revision + 1);
      },
      { target: { kind: "WebviewWindow", label: "main" } },
    );
    void subscription.catch(() => undefined);
    return () => {
      current = false;
      void subscription.then(
        (unlisten) => unlisten(),
        () => undefined,
      );
    };
  }, [native, open, visible]);

  useEffect(() => {
    if (!native || !open || !visible || busy) return;
    let current = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    async function refresh() {
      try {
        const next = await invoke<GameStatus>("game_status");
        if (!current) return;
        setStatus(next);
        if (next.enabled) timer = setTimeout(() => void refresh(), 1500);
      } catch {
        if (current) setError("failed");
      }
    }
    void refresh();
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [native, open, visible, busy, trackingRevision]);

  async function run(request: () => Promise<GameStatus>, resetDraft = false) {
    setBusy(true);
    setError(undefined);
    try {
      setStatus(await request());
      if (resetDraft) setDraft(undefined);
    } catch (reason) {
      setError(reason === "invalidGameRule" ? "invalid" : "failed");
    } finally {
      setBusy(false);
    }
  }

  function changeTracking(enable: boolean) {
    return run(
      () =>
        invoke<GameStatus>("game_set_tracking", {
          enabled: enable,
          rule: enable ? (rule ?? null) : null,
        }),
      enable,
    );
  }

  return (
    <details
      className="cloud-panel"
      onToggle={(event) => setOpen(event.currentTarget.open)}
    >
      <summary>{text.title}</summary>
      <div className="library-actions">
        {native && status?.supported !== false && (
          <button
            type="button"
            className="quiet-button"
            disabled={busy}
            onClick={() => void run(() => invoke<GameStatus>("game_status"))}
          >
            {text.refresh}
          </button>
        )}
      </div>
      {!native || status?.supported === false ? (
        <p>{text.unsupported}</p>
      ) : status ? (
        <>
          <p>{text.privacy}</p>
          <form
            className="library-editor"
            onSubmit={(event) => {
              event.preventDefault();
              void changeTracking(!enabled);
            }}
          >
            <label>
              {text.name}
              <input
                required
                maxLength={120}
                value={rule?.name ?? ""}
                disabled={busy || enabled}
                onChange={(event) =>
                  setDraft({
                    name: event.target.value,
                    executable: rule?.executable ?? "",
                  })
                }
              />
            </label>
            <label>
              {text.executable}
              <input
                required
                maxLength={1024}
                value={rule?.executable ?? ""}
                placeholder={text.example}
                disabled={busy || enabled}
                onChange={(event) =>
                  setDraft({
                    name: rule?.name ?? "",
                    executable: event.target.value,
                  })
                }
              />
            </label>
            <button className="quiet-button" disabled={busy}>
              {enabled ? text.disable : text.enable}
            </button>
          </form>
          <p role="status">
            {active
              ? `${active.gameId} · ${text.since} ${dates.format(active.startedAtMs)} · ${text.captureCount}: ${numbers.format(active.screenshotCount)}`
              : enabled
                ? text.waiting
                : text.disabled}
          </p>
          {!status.persistenceAvailable && (
            <p role="alert">{text.persistence}</p>
          )}
          <h3>{text.history}</h3>
          {status.history.length ? (
            <ul className="capture-history">
              {status.history.map((session, index) => (
                <li key={`${session.startedAtMs}-${index}`}>
                  <strong>{session.gameId}</strong>
                  {` · ${dates.format(session.startedAtMs)}`}
                  {session.endedAtMs !== null &&
                    ` – ${dates.format(session.endedAtMs)}`}
                  {` · ${text.captureCount}: ${numbers.format(session.screenshotCount)}`}
                </li>
              ))}
            </ul>
          ) : (
            <p>{text.empty}</p>
          )}
        </>
      ) : !error ? (
        <p role="status">{text.loading}</p>
      ) : null}
      {error && <p role="alert">{text[error]}</p>}
    </details>
  );
}
