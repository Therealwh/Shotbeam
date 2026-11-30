import {
  useCallback,
  useEffect,
  useEffectEvent,
  useRef,
  useState,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { EditorWorkspace } from "./EditorWorkspace";
import { Library, LibrarySortField, useLibrarySort } from "./Library";
import { Collections } from "./Collections";
import { GamePanel } from "./GamePanel";
import { GameCompareWorkspace } from "./GameCompareWorkspace";
import { SmartSearch } from "./SmartSearch";
import { OcrPanel } from "./OcrPanel";
import { RewindDuration, RewindPanel, useRewindDuration } from "./RewindPanel";
import { CloudPanel } from "./CloudPanel";
import { UpdatePanel } from "./UpdatePanel";
import ShelfSettings from "./ShelfSettings";
import { Appearance } from "./Appearance";
import {
  SettingsDialog,
  settingsCopy,
  type SettingsTab,
} from "./SettingsDialog";
import {
  EditorExportSettings,
  useEditorExportPreferences,
} from "./EditorExportSettings";
import { pngPreview } from "./preview";
import type { EditorProject } from "./editor";
import { errorMessage, messages } from "./i18n";
import { getCaptureState } from "./status";
import { useDesktop, type Cursor } from "./useDesktop";
import {
  resolveWorkspaceRequest,
  rewindShortcut,
  type WorkspaceRequest,
} from "./workspaceRequest";
import "./App.css";

const capturePreferencesKey = "shotbeam.capturePreferences";

function readCapturePreferences(): { monitorId: string; cursor: Cursor } {
  try {
    const stored = JSON.parse(
      localStorage.getItem(capturePreferencesKey) ?? "null",
    );
    return {
      monitorId: typeof stored?.monitorId === "string" ? stored.monitorId : "",
      cursor:
        stored?.cursor === "include" || stored?.cursor === "exclude"
          ? stored.cursor
          : "system",
    };
  } catch {
    return { monitorId: "", cursor: "system" };
  }
}

function App() {
  const desktop = useDesktop();
  const { language, hotkey } = desktop.settings;
  const text = messages[language];
  const [editor, setEditor] = useState<{
    id: string;
    url: string;
    project?: EditorProject;
  }>();
  const [workspaceRequest, setWorkspaceRequest] = useState<WorkspaceRequest>();
  const historyHeading = useRef<HTMLHeadingElement>(null);
  const [compare, setCompare] = useState(false);
  const [settingsTab, setSettingsTab] = useState<SettingsTab>();
  const editorPreferences = useEditorExportPreferences();
  const [librarySort, saveLibrarySort] = useLibrarySort();
  const [rewindDuration, saveRewindDuration] = useRewindDuration();
  const [publishing, setPublishing] = useState<string>();
  const [capturePreferences, setCapturePreferences] = useState(
    readCapturePreferences,
  );
  const monitorId = desktop.monitors.some(
    (monitor) =>
      !monitor.primary && monitor.id === capturePreferences.monitorId,
  )
    ? capturePreferences.monitorId
    : "";
  const cursor = desktop.status?.cursorControl
    ? capturePreferences.cursor
    : "system";

  function saveCapturePreferences(change: Partial<typeof capturePreferences>) {
    const next = { ...capturePreferences, ...change };
    setCapturePreferences(next);
    try {
      localStorage.setItem(capturePreferencesKey, JSON.stringify(next));
    } catch {
      // The current window still honors changes when storage is unavailable.
    }
  }
  const windows = desktop.status?.platform === "windows";
  const portal = desktop.status?.source === "portalManaged";
  const portalShortcut = desktop.status?.hotkeys.find(({ portal }) => portal);
  const captureState = desktop.status
    ? getCaptureState({ kind: "desktop", status: desktop.status })
    : getCaptureState({ kind: desktop.native ? "loading" : "browser" });
  useEffect(() => {
    document.documentElement.lang = language;
  }, [language]);

  const { setError } = desktop;
  const destination =
    workspaceRequest &&
    resolveWorkspaceRequest(workspaceRequest, {
      blocked: Boolean(editor || compare || publishing),
      libraryLoaded: desktop.libraryState !== "loading",
      captureId: desktop.selection ?? desktop.captures[0]?.id,
    });
  const destinationKind = destination?.kind;
  const rewindAction = rewindShortcut(destinationKind);
  const onRewindShortcutHandled = useCallback(() => {
    setWorkspaceRequest((current) =>
      current === workspaceRequest ? undefined : current,
    );
  }, [workspaceRequest]);
  const captureId =
    destination?.kind === "editCapture" ? destination.id : undefined;
  useEffect(() => {
    if (!workspaceRequest || !destinationKind) return;
    const finishRequest = () =>
      setWorkspaceRequest((current) =>
        current === workspaceRequest ? undefined : current,
      );
    if (destinationKind === "openRecentCaptures") {
      if (settingsTab) {
        setSettingsTab(undefined);
        return;
      }
      historyHeading.current?.focus();
      finishRequest();
      return;
    }
    if (!captureId) return;
    const id = captureId;
    let active = true;
    async function openEditor() {
      try {
        const document = await invoke<string | null>("read_capture_project", {
          id,
        });
        if (!active) return;
        const bytes = pngPreview(
          await invoke<ArrayBuffer | number[]>("read_capture", { id }),
        );
        if (!active) return;
        const project = document
          ? (JSON.parse(document) as EditorProject)
          : undefined;
        setSettingsTab(undefined);
        setEditor({ id, url: URL.createObjectURL(bytes), project });
      } catch (reason) {
        if (active) setError(reason);
      } finally {
        if (active) finishRequest();
      }
    }
    void openEditor();
    return () => {
      active = false;
    };
  }, [workspaceRequest, destinationKind, captureId, setError, settingsTab]);

  useEffect(
    () => () => {
      if (editor) URL.revokeObjectURL(editor.url);
    },
    [editor],
  );

  const onWorkspaceShortcut = useEffectEvent((action: unknown) => {
    const rewind = rewindShortcut(action);
    if (rewind) {
      setSettingsTab(undefined);
      setWorkspaceRequest({ kind: rewind });
    } else if (
      action === "openRecentCaptures" ||
      (action === "openEditor" && !editor)
    ) {
      setWorkspaceRequest({ kind: action });
    }
  });

  useEffect(() => {
    if (!desktop.native) return;
    let active = true;
    const subscription = listen<string>(
      "quick-shelf-publish",
      ({ payload }) => {
        if (active) {
          setSettingsTab(undefined);
          setPublishing(payload);
        }
      },
      { target: { kind: "WebviewWindow", label: "main" } },
    );
    const openSubscription = listen<string>(
      "quick-shelf-open",
      ({ payload }) => {
        if (active) setWorkspaceRequest({ kind: "editCapture", id: payload });
      },
      { target: { kind: "WebviewWindow", label: "main" } },
    );
    const autoOpenSubscription = listen<string>(
      "capture-open-editor",
      ({ payload }) => {
        if (active) setWorkspaceRequest({ kind: "editCapture", id: payload });
      },
      { target: { kind: "WebviewWindow", label: "main" } },
    );
    const shortcutSubscription = listen<unknown>(
      "open-workspace-shortcut",
      ({ payload }) => {
        if (active) onWorkspaceShortcut(payload);
      },
      { target: { kind: "WebviewWindow", label: "main" } },
    );
    const subscriptions = [
      shortcutSubscription,
      subscription,
      openSubscription,
      autoOpenSubscription,
    ];
    void Promise.allSettled(subscriptions);
    return () => {
      active = false;
      for (const pending of subscriptions) {
        void pending.then(
          (stop) => stop(),
          () => undefined,
        );
      }
    };
  }, [desktop.native]);

  const publication = publishing && (
    <div
      className="shelf-publication"
      role="dialog"
      aria-label={text.shelfPublish}
    >
      <button className="quiet-button" onClick={() => setPublishing(undefined)}>
        {text.shelfClose}
      </button>
      <CloudPanel
        key={publishing}
        id={publishing}
        language={language}
        initialOpen
      />
    </div>
  );

  if (compare) {
    return (
      <>
        {publication}
        <GameCompareWorkspace
          captures={desktop.captures}
          language={language}
          onClose={() => setCompare(false)}
          onPublish={setPublishing}
        />
      </>
    );
  }

  if (editor) {
    return (
      <>
        {publication}
        <EditorWorkspace
          id={editor.id}
          url={editor.url}
          initialProject={editor.project}
          preferences={editorPreferences}
          language={language}
          onClose={() => setEditor(undefined)}
        />
      </>
    );
  }

  const captureSelectors =
    windows && desktop.status ? (
      <>
        <label>
          {text.monitor}
          <select
            value={monitorId}
            onChange={(event) =>
              saveCapturePreferences({ monitorId: event.target.value })
            }
            disabled={desktop.busy}
          >
            <option value="">{text.mainMonitor}</option>
            {desktop.monitors
              .filter((monitor) => !monitor.primary)
              .map((monitor, index) => (
                <option key={monitor.id} value={monitor.id}>
                  {text.monitor} {index + 2} · {monitor.width} ×{" "}
                  {monitor.height}
                </option>
              ))}
          </select>
        </label>
        <label>
          {text.cursor}
          <select
            value={cursor}
            onChange={(event) =>
              saveCapturePreferences({
                cursor: event.target.value as Cursor,
              })
            }
            disabled={desktop.busy || !desktop.status.cursorControl}
          >
            <option value="system">{text.systemCursor}</option>
            <option value="include">{text.includeCursor}</option>
            <option value="exclude">{text.excludeCursor}</option>
          </select>
        </label>
      </>
    ) : null;
  const settingsText = settingsCopy[language];
  const imageBytes = desktop.captures.reduce(
    (total, capture) => total + capture.byteLen,
    0,
  );
  const imageMiB = new Intl.NumberFormat(language, {
    maximumFractionDigits: 2,
  }).format(imageBytes / 1024 ** 2);

  return (
    <div className="app-shell">
      {publication}
      <header className="app-bar">
        <div className="brand">
          <span className="brand-mark" aria-hidden="true" />
          Shotbeam
        </div>
        <button
          className="quiet-button"
          type="button"
          onClick={() => setSettingsTab("general")}
        >
          {settingsCopy[language].title}
        </button>
      </header>
      <main className="workspace" aria-label={text.workspace}>
        <div className="workspace-heading">
          <div>
            <h1>{text.captureTitle}</h1>
            <p>{portal ? text.portalHelp : text.captureHelp}</p>
          </div>
          {desktop.native && (
            <button
              className="primary-button"
              disabled={!desktop.status?.captureEnabled || desktop.busy}
              onClick={() =>
                void desktop.capture(
                  windows
                    ? {
                        command: "capture_windows_source",
                        cursor,
                        target: monitorId
                          ? { kind: "monitor", id: monitorId }
                          : { kind: "primary" },
                      }
                    : undefined,
                )
              }
            >
              {desktop.busy
                ? text.capturing
                : portal
                  ? text.portalCapture
                  : text.capture}
            </button>
          )}
        </div>
        {desktop.status?.waylandScreencast && (
          <div className="capture-options">
            <button
              className="quiet-button"
              type="button"
              disabled={desktop.busy}
              title={text.screencastHelp}
              onClick={() =>
                void desktop.capture({ command: "capture_wayland_screencast" })
              }
            >
              {text.screencastCapture}
            </button>
          </div>
        )}
        {desktop.error === "captureTimedOut" && (
          <p className="capture-feedback" role="alert">
            {errorMessage(language, desktop.error)}
          </p>
        )}
        {windows && desktop.status && (
          <div className="capture-options" aria-label={text.captureOptions}>
            {captureSelectors}
            <button
              className="quiet-button"
              disabled={desktop.busy || !desktop.status.captureEnabled}
              onClick={() =>
                void desktop.capture({ command: "pick_windows_source", cursor })
              }
            >
              {text.pickSource}
            </button>
            <button
              className="quiet-button"
              disabled={desktop.busy || cursor !== "system"}
              title={text.dxgiHelp}
              onClick={() =>
                void desktop.capture({
                  command: "capture_dxgi_display",
                  monitor: monitorId || null,
                })
              }
            >
              {text.dxgiCapture}
            </button>
            {desktop.monitors.length > 1 && (
              <button
                className="quiet-button"
                disabled={desktop.busy || !desktop.status.captureEnabled}
                onClick={() =>
                  void desktop.capture({
                    command: "capture_windows_source",
                    target: { kind: "all" },
                    cursor,
                  })
                }
              >
                {text.allMonitors}
              </button>
            )}
            <button
              className="quiet-button"
              disabled={desktop.busy || !desktop.status.captureEnabled}
              onClick={() =>
                void desktop.capture({
                  command: "start_region",
                  monitor: monitorId || null,
                  cursor,
                })
              }
            >
              {text.region}
            </button>
            <button
              className="quiet-button"
              disabled={desktop.busy || !desktop.status.captureEnabled}
              onClick={() =>
                void desktop.capture({ command: "repeat_region", cursor })
              }
            >
              {text.repeatRegion}
            </button>
            <span className="storage-label" title={text.sdrHelp}>
              SDR
            </span>
          </div>
        )}
        <section className="preview" aria-labelledby="preview-label">
          <header className="preview-header">
            <h2 id="preview-label">{text.preview}</h2>
            {desktop.selection && desktop.preview && (
              <div className="library-actions">
                <button
                  className="quiet-button"
                  onClick={() => {
                    if (desktop.selection)
                      setWorkspaceRequest({
                        kind: "editCapture",
                        id: desktop.selection,
                      });
                  }}
                >
                  {text.editCapture}
                </button>
                <button
                  className="quiet-button"
                  onClick={() =>
                    desktop.selection &&
                    void desktop.copyCapture(desktop.selection)
                  }
                >
                  {text.copyCapture}
                </button>
              </div>
            )}
          </header>
          <div className="viewfinder">
            {desktop.preview ? (
              <img src={desktop.preview} alt={text.preview} />
            ) : (
              <>
                <span className="frame-mark" aria-hidden="true">
                  <i />
                  <i />
                  <i />
                  <i />
                </span>
                <strong>
                  {desktop.selection ? text.previewLoading : text.emptyTitle}
                </strong>
                {!desktop.selection && <p>{text.emptyHelp}</p>}
              </>
            )}
          </div>
        </section>
        {desktop.native && (
          <section
            className="workspace-details"
            aria-labelledby="history-label"
          >
            <h2 id="history-label" ref={historyHeading} tabIndex={-1}>
              {text.captures}
            </h2>
            <Library
              items={desktop.captures}
              publishedIds={desktop.publishedIds}
              sort={librarySort}
              onSortChange={saveLibrarySort}
              selection={desktop.selection}
              language={language}
              onSelect={desktop.setSelection}
              onUpdate={desktop.updateMetadata}
              onRemove={desktop.remove}
            />
          </section>
        )}
        {desktop.native && (
          <Collections
            items={desktop.captures}
            collections={desktop.collections}
            language={language}
            onCreateCollection={desktop.createCollection}
            onDeleteCollection={desktop.deleteCollection}
            onBatchAction={desktop.batchAction}
          />
        )}
        {desktop.native && (
          <div className="library-actions">
            <button
              className="quiet-button"
              onClick={() => setSettingsTab("cloud")}
            >
              {settingsCopy[language].publishing}
            </button>
            <button
              className="quiet-button"
              type="button"
              onClick={() => setSettingsTab("privacy")}
            >
              {settingsText.smartSearch}
            </button>
            <button className="quiet-button" onClick={() => setCompare(true)}>
              {settingsCopy[language].compare}
            </button>
          </div>
        )}
        {windows && (
          <RewindPanel
            language={language}
            shortcut={rewindAction}
            onShortcutHandled={onRewindShortcutHandled}
            durationSeconds={rewindDuration}
            onDurationChange={saveRewindDuration}
          />
        )}
        {windows && desktop.preview && desktop.selection && (
          <OcrPanel
            key={desktop.selection}
            id={desktop.selection}
            previewUrl={desktop.preview}
            language={language}
          />
        )}
      </main>
      <SettingsDialog
        language={language}
        openTab={settingsTab}
        onTabChange={setSettingsTab}
        onClose={() => setSettingsTab(undefined)}
        feedback={
          desktop.error ? errorMessage(language, desktop.error) : undefined
        }
        panels={{
          general: (
            <fieldset className="shelf-settings" disabled={desktop.saving}>
              <legend>{text.general}</legend>
              <label className="language">
                <span>{text.language}</span>
                <select
                  value={language}
                  disabled={desktop.saving || (desktop.native && !hotkey)}
                  onChange={(event) =>
                    void desktop.saveSettings({
                      language: event.target.value === "ru" ? "ru" : "en",
                    })
                  }
                >
                  <option value="en" lang="en">
                    English
                  </option>
                  <option value="ru" lang="ru">
                    Русский
                  </option>
                </select>
              </label>
              {windows && (
                <label>
                  <input
                    type="checkbox"
                    checked={desktop.launchAtSignIn ?? false}
                    disabled={desktop.launchAtSignIn === undefined}
                    onChange={(event) =>
                      void desktop.saveLaunchAtSignIn(
                        event.currentTarget.checked,
                      )
                    }
                  />
                  {text.launchAtSignIn}
                </label>
              )}
              {desktop.status?.trayAvailable && hotkey && (
                <label>
                  <input
                    type="checkbox"
                    checked={desktop.settings.startInTray}
                    onChange={(event) =>
                      void desktop.saveSettings({
                        startInTray: event.currentTarget.checked,
                      })
                    }
                  />
                  {text.startInTray}
                </label>
              )}
            </fieldset>
          ),
          capture: (
            <>
              <p>{settingsText.captureFormat}</p>
              {captureSelectors && (
                <div className="capture-options">{captureSelectors}</div>
              )}
              {desktop.native && hotkey && (
                <ShelfSettings
                  settings={desktop.settings}
                  disabled={desktop.saving}
                  onChange={(change) => void desktop.saveSettings(change)}
                />
              )}
            </>
          ),
          editor: (
            <EditorExportSettings
              language={language}
              preferences={editorPreferences}
            />
          ),
          hotkeys: desktop.native ? (
            desktop.status && (hotkey || portalShortcut) ? (
              <section aria-labelledby="hotkeys-label">
                <h2 id="hotkeys-label">{text.hotkeys}</h2>
                {portalShortcut ? (
                  <div className="shortcut-setting">
                    <p>{text.portalShortcutHelp}</p>
                    <button
                      className="quiet-button"
                      type="button"
                      onClick={() =>
                        void desktop.setWaylandCaptureShortcut(
                          !portalShortcut.active && !portalShortcut.pending,
                        )
                      }
                    >
                      {portalShortcut.active
                        ? text.portalShortcutDisable
                        : portalShortcut.pending
                          ? text.portalShortcutCancel
                          : text.portalShortcutEnable}
                    </button>
                    <p role="status">
                      {portalShortcut.active
                        ? text.portalShortcutActive
                        : portalShortcut.pending
                          ? text.portalShortcutPending
                          : null}
                    </p>
                  </div>
                ) : desktop.status.hotkeys.length === 0 ? (
                  <p>{errorMessage(language, "hotkeyUnavailable")}</p>
                ) : (
                  <>
                    <p id="hotkey-help">{text.hotkeyHelp}</p>
                    {desktop.status.hotkeys.map(({ action, active }) => {
                      const [label, binding] = {
                        capture: [text.captureHotkey, hotkey],
                        activeWindow: [
                          text.activeWindowHotkey,
                          desktop.settings.activeWindowHotkey,
                        ],
                        activeMonitor: [
                          text.activeMonitorHotkey,
                          desktop.settings.activeMonitorHotkey,
                        ],
                        region: [
                          text.regionHotkey,
                          desktop.settings.regionHotkey,
                        ],
                        openEditor: [
                          text.openEditorHotkey,
                          desktop.settings.openEditorHotkey,
                        ],
                        openRecentCaptures: [
                          text.openRecentCapturesHotkey,
                          desktop.settings.openRecentCapturesHotkey,
                        ],
                        quickGameScreenshot: [
                          text.quickGameScreenshotHotkey,
                          desktop.settings.quickGameScreenshotHotkey,
                        ],
                        toggleGameMode: [
                          text.toggleGameModeHotkey,
                          desktop.settings.toggleGameModeHotkey,
                        ],
                        startReplayBuffer: [
                          text.startReplayBufferHotkey,
                          desktop.settings.startReplayBufferHotkey,
                        ],
                        saveLastReplay: [
                          text.saveLastReplayHotkey,
                          desktop.settings.saveLastReplayHotkey,
                        ],
                      }[action];
                      const id = `hotkey-${action}`;
                      const inactive = binding && !active;
                      return (
                        <form
                          className="shortcut-setting"
                          key={`${action}:${binding ?? ""}`}
                          onSubmit={(event) => {
                            event.preventDefault();
                            const value = new FormData(event.currentTarget).get(
                              "hotkey",
                            );
                            if (typeof value === "string")
                              void desktop.saveHotkey(action, {
                                kind: "set",
                                binding: value.trim(),
                              });
                          }}
                        >
                          <label htmlFor={id}>{label}</label>
                          <div className="shortcut-field">
                            <input
                              id={id}
                              name="hotkey"
                              defaultValue={binding ?? ""}
                              placeholder={text.hotkeyUnassigned}
                              required
                              maxLength={128}
                              disabled={desktop.saving}
                              aria-describedby={
                                inactive
                                  ? `hotkey-help ${id}-inactive`
                                  : "hotkey-help"
                              }
                            />
                            <button
                              className="quiet-button"
                              disabled={desktop.saving}
                            >
                              {text.save}
                            </button>
                            <button
                              className="quiet-button"
                              type="button"
                              disabled={desktop.saving}
                              onClick={(event) => {
                                event.currentTarget.form?.reset();
                                void desktop.saveHotkey(action, {
                                  kind: "reset",
                                });
                              }}
                            >
                              {text.hotkeyReset}
                            </button>
                          </div>
                          {inactive && (
                            <p id={`${id}-inactive`}>
                              {errorMessage(language, "inactive")}
                            </p>
                          )}
                        </form>
                      );
                    })}
                  </>
                )}
              </section>
            ) : (
              <p>{errorMessage(language, "hotkeyUnavailable")}</p>
            )
          ) : undefined,
          gaming: desktop.native ? (
            <>
              <GamePanel
                language={language}
                visible={settingsTab === "gaming"}
              />
              <div className="capture-options">
                <LibrarySortField
                  language={language}
                  sort={librarySort}
                  onChange={saveLibrarySort}
                />
              </div>
              {windows && (
                <div className="capture-options">
                  <RewindDuration
                    language={language}
                    value={rewindDuration}
                    onChange={saveRewindDuration}
                  />
                </div>
              )}
            </>
          ) : undefined,
          cloud: desktop.native ? (
            <CloudPanel
              id={desktop.selection}
              language={language}
              initialOpen
            />
          ) : undefined,
          privacy: (
            <>
              <p>{settingsText.telemetry}</p>
              <p>{settingsText.ocrHelp}</p>
              {desktop.native && (
                <SmartSearch
                  language={language}
                  visible={settingsTab === "privacy"}
                  onSelect={(id) => {
                    desktop.setSelection(id);
                    setSettingsTab(undefined);
                  }}
                />
              )}
            </>
          ),
          storage: desktop.native ? (
            <>
              <p>{settingsText.storageHelp}</p>
              <div className="library-actions">
                <button
                  className="quiet-button"
                  type="button"
                  onClick={() => {
                    setError(undefined);
                    void invoke("open_library_folder").catch(setError);
                  }}
                >
                  {settingsText.openLibraryFolder}
                </button>
              </div>
              <p role="status">
                {desktop.libraryState === "ready"
                  ? `${settingsText.imageSize} · ${imageMiB} ${settingsText.mebibytes}`
                  : desktop.libraryState === "loading"
                    ? settingsText.imageSizeLoading
                    : settingsText.imageSizeUnavailable}
              </p>
            </>
          ) : undefined,
          appearance: <Appearance language={language} />,
          updates: desktop.native ? (
            <UpdatePanel language={language} />
          ) : undefined,
        }}
      />
      <footer className="status-bar">
        <div className="status" role="status">
          <span
            className="status-light"
            data-active={captureState === "ready" && !desktop.error}
            aria-hidden="true"
          />
          <span>
            {desktop.error
              ? errorMessage(language, desktop.error)
              : text[captureState]}
          </span>
        </div>
        <span className="storage-label">{text.localOnly}</span>
      </footer>
    </div>
  );
}

export default App;
