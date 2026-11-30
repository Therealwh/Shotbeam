import { useEffect, useId, useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Language } from "./i18n";

type Status = { enabled: boolean; version: string };
type Release = { version: string; notes: string | null };
type Activity = "checking" | "installing" | "restarting";
type Notice =
  | "disabled"
  | "busy"
  | "recording"
  | "checkFailed"
  | "releaseChanged"
  | "installFailed"
  | "upToDate"
  | "statusFailed";

const messages = {
  en: {
    installed: "Installed version",
    channel: "This build uses a single update channel set at build time.",
    noChannel: "This build has no active update channel.",
    automatic: "Automatically check for updates",
    automaticHelp:
      "Check once per app session. Choose Install and restart to apply an update.",
    preferenceFailed: "Could not save this setting for future sessions.",
    check: "Check for updates",
    install: "Install and restart",
    available: "Update available",
    checking: "Checking for updates…",
    installing: "Downloading, verifying, and installing the update…",
    restarting: "Update installed. Restarting Shotbeam…",
    disabled: "Updates are unavailable in this build.",
    busy: "An update is already being installed.",
    recording: "Stop Frame Rewind before installing the update.",
    checkFailed: "Could not check for updates. Try again.",
    releaseChanged: "The available release changed. Check for updates again.",
    installFailed: "Could not verify or install the update. Try again.",
    upToDate: "Shotbeam is up to date.",
    statusFailed: "Could not read update settings.",
  },
  ru: {
    installed: "Установленная версия",
    channel:
      "Приложение использует один канал обновлений, выбранный при сборке.",
    noChannel: "У этой сборки нет активного канала обновлений.",
    automatic: "Автоматически проверять обновления",
    automaticHelp:
      "Проверка выполняется один раз за сеанс. Чтобы применить обновление, выберите «Установить и перезапустить».",
    preferenceFailed: "Не удалось сохранить настройку для следующих сеансов.",
    check: "Проверить обновления",
    install: "Установить и перезапустить",
    available: "Доступно обновление",
    checking: "Проверяем наличие обновлений…",
    installing: "Загружаем, проверяем и устанавливаем обновление…",
    restarting: "Обновление установлено. Перезапускаем Shotbeam…",
    disabled: "В этой сборке обновления недоступны.",
    busy: "Обновление уже устанавливается.",
    recording: "Остановите запись в режиме перемотки перед обновлением.",
    checkFailed: "Не удалось проверить обновления. Попробуйте ещё раз.",
    releaseChanged: "Доступная версия изменилась. Проверьте обновления снова.",
    installFailed:
      "Не удалось проверить или установить обновление. Попробуйте ещё раз.",
    upToDate: "Установлена актуальная версия Shotbeam.",
    statusFailed: "Не удалось получить сведения об обновлениях.",
  },
};

const preferenceKey = "shotbeam.automaticUpdateChecks";

type Snapshot = {
  automatic: boolean;
  preferenceFailed?: boolean;
  status?: Status;
  activity?: Activity;
  notice?: Notice;
  release?: Release;
};

function readAutomaticPreference() {
  try {
    return window.localStorage.getItem(preferenceKey) === "true";
  } catch {
    return false;
  }
}

export function createUpdateSession() {
  let snapshot: Snapshot = { automatic: false };
  let startup: Promise<void> | undefined;
  let checkedThisSession = false;
  const listeners = new Set<() => void>();

  function publish(change: Partial<Snapshot>) {
    snapshot = { ...snapshot, ...change };
    for (const listener of listeners) listener();
  }

  async function check() {
    if (!snapshot.status?.enabled || snapshot.activity) return;
    checkedThisSession = true;
    publish({ activity: "checking", notice: undefined, release: undefined });
    try {
      const release = await invoke<Release | null>("update_check");
      publish({
        activity: undefined,
        release: release ?? undefined,
        notice: release ? undefined : "upToDate",
      });
    } catch {
      publish({ activity: undefined, notice: "checkFailed" });
    }
  }

  function maybeCheckAutomatically() {
    // A manual check also satisfies the startup check for this session.
    if (snapshot.automatic && !checkedThisSession) return check();
  }

  return {
    getSnapshot: () => snapshot,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    start() {
      return (startup ??= invoke<Status>("update_status").then(
        (status) => {
          publish({
            status,
            automatic: readAutomaticPreference(),
            notice: status.enabled ? undefined : "disabled",
          });
          return maybeCheckAutomatically();
        },
        () => publish({ notice: "statusFailed" }),
      ));
    },
    setAutomatic(automatic: boolean) {
      if (!snapshot.status?.enabled) return;
      let preferenceFailed = false;
      try {
        window.localStorage.setItem(preferenceKey, String(automatic));
      } catch {
        preferenceFailed = true;
      }
      publish({ automatic, preferenceFailed });
      return maybeCheckAutomatically();
    },
    check,
    async install(version: string) {
      if (
        !snapshot.status?.enabled ||
        snapshot.activity ||
        snapshot.release?.version !== version
      )
        return;
      publish({ activity: "installing", notice: undefined });
      try {
        await invoke<void>("update_install", { version });
        publish({ activity: "restarting" });
      } catch (error) {
        if (error === "releaseChanged" || error === "checkFailed") {
          publish({ activity: undefined, release: undefined, notice: error });
        } else {
          publish({
            activity: undefined,
            notice:
              error === "recording" || error === "busy"
                ? error
                : "installFailed",
          });
        }
      }
    },
  };
}

// The WebView keeps this state when switching between workspace, editor, and compare.
const updateSession = createUpdateSession();

export function UpdatePanel({ language }: { language: Language }) {
  const text = messages[language];
  const helpId = useId();
  const { activity, automatic, notice, preferenceFailed, release, status } =
    useSyncExternalStore(updateSession.subscribe, updateSession.getSnapshot);

  useEffect(() => {
    void updateSession.start();
  }, []);

  return (
    <>
      {status && (
        <>
          <p>
            {text.installed} · {status.version}
          </p>
          <p>{status.enabled ? text.channel : text.noChannel}</p>
        </>
      )}
      {status?.enabled && (
        <>
          <label>
            <input
              type="checkbox"
              checked={automatic}
              aria-describedby={helpId}
              onChange={(event) =>
                void updateSession.setAutomatic(event.currentTarget.checked)
              }
            />{" "}
            {text.automatic}
          </label>
          <p id={helpId}>{text.automaticHelp}</p>
          {preferenceFailed && <p role="alert">{text.preferenceFailed}</p>}
          <div className="library-actions">
            <button
              type="button"
              className="quiet-button"
              disabled={!!activity}
              onClick={() => void updateSession.check()}
            >
              {text.check}
            </button>
            {release && (
              <button
                type="button"
                className="primary-button"
                disabled={!!activity}
                onClick={() => void updateSession.install(release.version)}
              >
                {text.install}
              </button>
            )}
          </div>
        </>
      )}
      <div role="status">
        {release && (
          <p>
            {text.available} · {release.version}
          </p>
        )}
        {activity && <p>{text[activity]}</p>}
        {notice && <p>{text[notice]}</p>}
      </div>
      {release?.notes && (
        <p style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
          {release.notes}
        </p>
      )}
    </>
  );
}
