import { useCallback, useEffect, useRef, useState } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { Language } from "./i18n";
import type { DesktopStatus } from "./status";
import type { CaptureBatchAction, CaptureCollection } from "./Collections";
import { pngPreview } from "./preview";

export interface CaptureMetadata {
  name: string | null;
  favorite: boolean;
  tags: string[];
}

export interface Capture extends CaptureMetadata {
  id: string;
  width: number;
  height: number;
  createdAtMs: number;
  byteLen: number;
  gameName?: string | null;
}

interface Settings {
  language: Language;
  hotkey: string;
  activeWindowHotkey: string;
  activeMonitorHotkey: string;
  regionHotkey: string | null;
  openEditorHotkey: string | null;
  openRecentCapturesHotkey: string | null;
  quickGameScreenshotHotkey: string | null;
  toggleGameModeHotkey: string | null;
  startReplayBufferHotkey: string | null;
  saveLastReplayHotkey: string | null;
  openEditorAfterCapture: boolean;
  startInTray: boolean;
  quickShelfEnabled: boolean;
  quickShelfDurationMs: number;
  quickShelfCorner: "topLeft" | "topRight" | "bottomLeft" | "bottomRight";
}

export interface CaptureMonitor {
  id: string;
  width: number;
  height: number;
  primary: boolean;
}

export type Cursor = "system" | "include" | "exclude";
export type CaptureTarget =
  { kind: "primary" | "all" } | { kind: "monitor"; id: string };

type CaptureAction =
  | { command: "capture_wayland_screencast" }
  | { command: "capture_windows_source"; target: CaptureTarget; cursor: Cursor }
  | { command: "capture_dxgi_display"; monitor: string | null }
  | { command: "pick_windows_source"; cursor: Cursor }
  | { command: "start_region"; monitor: string | null; cursor: Cursor }
  | { command: "repeat_region"; cursor: Cursor };

export type HotkeyAction =
  | "capture"
  | "activeWindow"
  | "activeMonitor"
  | "region"
  | "openEditor"
  | "openRecentCaptures"
  | "quickGameScreenshot"
  | "toggleGameMode"
  | "startReplayBuffer"
  | "saveLastReplay";
export type HotkeyChange = { kind: "set"; binding: string } | { kind: "reset" };

interface Status extends DesktopStatus {
  trayAvailable: boolean;
  cursorControl: boolean;
  waylandScreencast: boolean;
  source: "primaryMonitor" | "portalManaged" | null;
  hotkeys: {
    action: HotkeyAction;
    active: boolean;
    portal: boolean;
    pending: boolean;
  }[];
}

export function useDesktop() {
  const native = isTauri();
  const [status, setStatus] = useState<Status>();
  const [launchAtSignIn, setLaunchAtSignIn] = useState<boolean>();
  const [monitors, setMonitors] = useState<CaptureMonitor[]>([]);
  const [settings, setSettings] = useState<Settings>({
    language: "en",
    hotkey: "",
    activeWindowHotkey: "",
    activeMonitorHotkey: "",
    regionHotkey: null,
    openEditorHotkey: null,
    openRecentCapturesHotkey: null,
    quickGameScreenshotHotkey: null,
    toggleGameModeHotkey: null,
    startReplayBufferHotkey: null,
    saveLastReplayHotkey: null,
    openEditorAfterCapture: false,
    startInTray: false,
    quickShelfEnabled: true,
    quickShelfDurationMs: 8000,
    quickShelfCorner: "bottomRight",
  });
  const [collections, setCollections] = useState<CaptureCollection[]>([]);
  const [captures, setCaptures] = useState<Capture[]>([]);
  const [libraryState, setLibraryState] = useState<
    "loading" | "ready" | "unavailable"
  >("loading");
  const [publishedIds, setPublishedIds] = useState<ReadonlySet<string>>();
  const [selection, setSelection] = useState<string>();
  const [preview, setPreview] = useState<string>();
  const [error, setError] = useState<unknown>();
  const [busy, setBusy] = useState(false);
  const [saving, setSaving] = useState(false);

  const windows = status?.platform === "windows";
  useEffect(() => {
    if (!windows) return;
    let active = true;
    void invoke<boolean>("get_launch_at_sign_in").then(
      (enabled) => {
        if (active) setLaunchAtSignIn(enabled);
      },
      (reason) => {
        if (active) setError(reason);
      },
    );
    return () => {
      active = false;
    };
  }, [windows]);

  const statusRequest = useRef(0);
  const refreshStatus = useCallback(async () => {
    const request = ++statusRequest.current;
    const next = await invoke<Status>("app_status");
    if (request === statusRequest.current) setStatus(next);
  }, []);

  useEffect(() => {
    if (status?.platform !== "windows") return;
    let active = true;
    void invoke<CaptureMonitor[]>("capture_monitors").then(
      (items) => {
        if (active) setMonitors(items);
      },
      (reason) => {
        if (active) setError(reason);
      },
    );
    return () => {
      active = false;
    };
  }, [status]);

  const acceptCapture = useCallback(
    (capture: Omit<Capture, keyof CaptureMetadata>) => {
      setError(undefined);
      setCaptures((previous) => [
        {
          name: null,
          favorite: false,
          tags: [],
          ...previous.find(({ id }) => id === capture.id),
          ...capture,
        },
        ...previous.filter(({ id }) => id !== capture.id),
      ]);
      setSelection(capture.id);
    },
    [],
  );

  const removeFromView = useCallback((ids: ReadonlySet<string>) => {
    setCaptures((items) => items.filter(({ id }) => !ids.has(id)));
    setCollections((items) =>
      items.map((item) => ({
        ...item,
        captureIds: item.captureIds.filter((id) => !ids.has(id)),
      })),
    );
    setSelection((selected) =>
      selected && ids.has(selected) ? undefined : selected,
    );
  }, []);

  useEffect(() => {
    if (!native) return;
    let active = true;
    const subscriptions: UnlistenFn[] = [];
    const onError = (error: unknown) => {
      if (active) setError(error);
    };
    const retain = (unlisten: UnlistenFn) => {
      if (active) subscriptions.push(unlisten);
      else unlisten();
    };
    const mainWindow = {
      target: { kind: "WebviewWindow", label: "main" },
    } as const;
    void listen<Capture>(
      "capture-saved",
      ({ payload }) => {
        if (active) acceptCapture(payload);
      },
      mainWindow,
    ).then(retain, onError);
    void listen<string>(
      "quick-shelf-open",
      ({ payload }) => {
        if (active) setSelection(payload);
      },
      { target: { kind: "WebviewWindow", label: "main" } },
    ).then(retain, onError);
    void listen<string>(
      "quick-shelf-deleted",
      ({ payload }) => {
        if (active) removeFromView(new Set([payload]));
      },
      { target: { kind: "WebviewWindow", label: "main" } },
    ).then(retain, onError);
    void listen(
      "capture-error",
      ({ payload }) => onError(payload),
      mainWindow,
    ).then(retain, onError);
    void listen(
      "settings-changed",
      () => void refreshStatus().catch(onError),
      mainWindow,
    ).then(
      (unlisten) => {
        retain(unlisten);
        if (active) void refreshStatus().catch(onError);
      },
      (error) => {
        onError(error);
        if (active) void refreshStatus().catch(onError);
      },
    );
    let publicationRequest = 0;
    function refreshPublishedIds() {
      const request = ++publicationRequest;
      void invoke<string[]>("local_published_capture_ids").then(
        (ids) => {
          if (active && request === publicationRequest)
            setPublishedIds(new Set(ids));
        },
        () => {
          if (active && request === publicationRequest)
            setPublishedIds(undefined);
        },
      );
    }
    void listen(
      "publication-history-changed",
      refreshPublishedIds,
      mainWindow,
    ).then((unlisten) => {
      retain(unlisten);
      if (active) refreshPublishedIds();
    }, refreshPublishedIds);
    void invoke<Settings>("get_settings").then((value) => {
      if (active) setSettings(value);
    }, onError);
    void invoke<CaptureCollection[]>("list_collections").then((items) => {
      if (active) setCollections(items);
    }, onError);
    void invoke<Capture[]>("list_library").then(
      (items) => {
        if (!active) return;
        setCaptures((current) => [
          ...current,
          ...items.filter((item) => !current.some(({ id }) => id === item.id)),
        ]);
        setSelection((current) => current ?? items[0]?.id);
        setLibraryState("ready");
      },
      (error) => {
        onError(error);
        if (active) setLibraryState("unavailable");
      },
    );
    return () => {
      active = false;
      subscriptions.forEach((unlisten) => unlisten());
    };
  }, [native, acceptCapture, refreshStatus, removeFromView]);

  useEffect(() => {
    setPreview(undefined);
    if (!selection) return;
    let active = true;
    let url: string | undefined;
    void invoke<ArrayBuffer | number[]>("read_capture", { id: selection }).then(
      (image) => {
        if (!active) return;
        url = URL.createObjectURL(pngPreview(image));
        setPreview(url);
      },
      (error) => {
        if (active) setError(error);
      },
    );
    return () => {
      active = false;
      if (url) URL.revokeObjectURL(url);
    };
  }, [selection]);

  async function capture(action?: CaptureAction) {
    setBusy(true);
    setError(undefined);
    try {
      if (action) {
        const { command, ...args } = action;
        const result = await invoke<Capture | null>(command, args);
        if (result) acceptCapture(result);
      } else {
        acceptCapture(await invoke<Capture>("capture_screen"));
      }
    } catch (error) {
      if (error !== "captureCancelled") setError(error);
    } finally {
      setBusy(false);
    }
  }

  async function createCollection(name: string) {
    const collection = await invoke<CaptureCollection>("create_collection", {
      name,
    });
    setCollections((items) => [...items, collection]);
  }

  async function deleteCollection(collectionId: string) {
    await invoke("delete_collection", { collectionId });
    setCollections((items) => items.filter(({ id }) => id !== collectionId));
  }

  async function batchAction(action: CaptureBatchAction) {
    await invoke("apply_capture_batch", { action });
    const ids = new Set(action.captureIds);
    switch (action.kind) {
      case "delete":
        removeFromView(ids);
        break;
      case "setFavorite":
        setCaptures((items) =>
          items.map((item) =>
            ids.has(item.id) ? { ...item, favorite: action.favorite } : item,
          ),
        );
        break;
      default:
        setCollections((items) =>
          items.map((item) => {
            if (item.id !== action.collectionId) return item;
            const captureIds =
              action.kind === "addToCollection"
                ? [...new Set([...item.captureIds, ...ids])]
                : item.captureIds.filter((id) => !ids.has(id));
            return { ...item, captureIds };
          }),
        );
    }
  }

  async function updateMetadata(id: string, metadata: CaptureMetadata) {
    try {
      const updated = await invoke<CaptureMetadata>("update_capture_metadata", {
        id,
        metadata,
      });
      setCaptures((items) =>
        items.map((item) => (item.id === id ? { ...item, ...updated } : item)),
      );
    } catch (reason) {
      setError(reason);
    }
  }

  async function remove(id: string) {
    try {
      await invoke("remove_capture", { id });
      removeFromView(new Set([id]));
    } catch (reason) {
      setError(reason);
    }
  }

  async function copyCapture(id: string) {
    try {
      await invoke("copy_capture", { id });
      setError(undefined);
    } catch (reason) {
      setError(reason);
    }
  }

  async function saveSettings(change: Partial<Settings>) {
    const next = { ...settings, ...change };
    setSaving(true);
    setError(undefined);
    try {
      setSettings(
        native
          ? await invoke<Settings>("update_settings", { settings: next })
          : next,
      );
    } catch (error) {
      setError(error);
    } finally {
      setSaving(false);
    }
  }

  async function saveLaunchAtSignIn(enabled: boolean) {
    setSaving(true);
    setError(undefined);
    try {
      setLaunchAtSignIn(
        await invoke<boolean>("set_launch_at_sign_in", { enabled }),
      );
    } catch (error) {
      setError(error);
    } finally {
      setSaving(false);
    }
  }

  async function setWaylandCaptureShortcut(enabled: boolean) {
    setError(undefined);
    try {
      await invoke("set_wayland_capture_shortcut", { enabled });
      await refreshStatus();
    } catch (error) {
      setError(error);
    }
  }

  async function saveHotkey(action: HotkeyAction, change: HotkeyChange) {
    setSaving(true);
    setError(undefined);
    try {
      setSettings(await invoke<Settings>("update_hotkey", { action, change }));
    } catch (error) {
      setError(error);
    } finally {
      try {
        await refreshStatus();
      } catch (error) {
        setError((previous: unknown) => previous ?? error);
      } finally {
        setSaving(false);
      }
    }
  }

  return {
    native,
    status,
    monitors,
    settings,
    launchAtSignIn,
    saveLaunchAtSignIn,
    captures,
    libraryState,
    publishedIds,
    collections,
    createCollection,
    deleteCollection,
    batchAction,
    selection,
    setSelection,
    preview,
    error,
    busy,
    saving,
    capture,
    saveSettings,
    saveHotkey,
    setWaylandCaptureShortcut,
    updateMetadata,
    remove,
    copyCapture,
    setError,
  };
}
