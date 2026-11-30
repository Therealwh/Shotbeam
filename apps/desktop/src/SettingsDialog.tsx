import { useLayoutEffect, useRef, type ReactNode } from "react";
import type { Language } from "./i18n";
import "./settings.css";

const tabs = [
  "general",
  "capture",
  "editor",
  "hotkeys",
  "gaming",
  "cloud",
  "privacy",
  "storage",
  "appearance",
  "updates",
] as const;

export type SettingsTab = (typeof tabs)[number];

export const settingsCopy = {
  en: {
    title: "Settings",
    close: "Close settings",
    general: "General",
    capture: "Capture",
    editor: "Editor",
    hotkeys: "Hotkeys",
    gaming: "Gaming",
    cloud: "Cloud",
    privacy: "Privacy",
    storage: "Storage",
    appearance: "Appearance",
    updates: "Updates",
    publishing: "Publishing",
    smartSearch: "Smart Search",
    compare: "Compare screenshots",
    captureFormat:
      "Original captures are saved as lossless PNG. Choose JPEG or WebP for exports in Editor settings.",
    telemetry: "Shotbeam does not collect telemetry.",
    ocrHelp:
      "Text recognition and indexing require separate consent. Open a screenshot to use the privacy tools.",
    storageHelp:
      "Shotbeam stores screenshots in its local application data folder.",
    imageSize: "Saved PNGs",
    imageSizeUnavailable: "The size of the library is unavailable.",
    imageSizeLoading: "Reading library size…",
    mebibytes: "MiB",
    openLibraryFolder: "Open screenshots folder",
  },
  ru: {
    title: "Настройки",
    close: "Закрыть настройки",
    general: "Общие",
    capture: "Захват",
    editor: "Редактор",
    hotkeys: "Горячие клавиши",
    gaming: "Игры",
    cloud: "Облако",
    privacy: "Приватность",
    storage: "Хранилище",
    appearance: "Внешний вид",
    updates: "Обновления",
    publishing: "Публикация",
    smartSearch: "Умный поиск",
    compare: "Сравнить снимки",
    captureFormat:
      "Оригиналы сохраняются в PNG без потерь. JPEG и WebP доступны в настройках экспорта редактора.",
    telemetry: "Shotbeam не собирает телеметрию.",
    ocrHelp:
      "Распознавание текста и сохранение его для поиска требуют отдельных подтверждений. Выберите снимок, чтобы открыть инструменты приватности.",
    storageHelp: "Shotbeam хранит снимки в локальной папке данных приложения.",
    imageSize: "Сохранённые PNG",
    imageSizeUnavailable: "Не удалось определить размер библиотеки.",
    imageSizeLoading: "Определяем размер библиотеки…",
    mebibytes: "МиБ",
    openLibraryFolder: "Открыть папку снимков",
  },
};

export function SettingsDialog({
  language,
  openTab,
  onTabChange,
  onClose,
  panels,
  feedback,
}: {
  language: Language;
  openTab?: SettingsTab;
  onTabChange: (tab: SettingsTab) => void;
  onClose: () => void;
  panels: Partial<Record<SettingsTab, ReactNode>>;
  feedback?: string;
}) {
  const text = settingsCopy[language];
  const dialog = useRef<HTMLDialogElement>(null);
  const available = tabs.filter((tab) => panels[tab] != null);
  const open = openTab !== undefined;
  const active = openTab && available.includes(openTab) ? openTab : "general";

  useLayoutEffect(() => {
    const element = dialog.current;
    if (!element) return;
    if (open && !element.open) {
      element.showModal();
      element.querySelector<HTMLButtonElement>("[aria-selected=true]")?.focus();
    } else if (!open && element.open) {
      element.close();
    }
  }, [open]);

  return (
    <dialog
      ref={dialog}
      className="settings-dialog"
      aria-labelledby="settings-title"
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
    >
      <header className="settings-header">
        <h2 id="settings-title">{text.title}</h2>
        <button className="quiet-button" type="button" onClick={onClose}>
          {text.close}
        </button>
      </header>
      <div className="settings-body">
        <div
          className="settings-nav"
          role="tablist"
          aria-label={text.title}
          aria-orientation="vertical"
        >
          {available.map((tab, index) => (
            <button
              key={tab}
              id={`settings-tab-${tab}`}
              role="tab"
              type="button"
              tabIndex={active === tab ? 0 : -1}
              aria-selected={active === tab}
              aria-controls={`settings-panel-${tab}`}
              onClick={() => onTabChange(tab)}
              onKeyDown={(event) => {
                const count = available.length;
                const next = {
                  ArrowUp: (index + count - 1) % count,
                  ArrowDown: (index + 1) % count,
                  Home: 0,
                  End: count - 1,
                }[event.key];
                if (next === undefined) return;
                event.preventDefault();
                const target = available[next];
                onTabChange(target);
                document.getElementById(`settings-tab-${target}`)?.focus();
              }}
            >
              {text[tab]}
            </button>
          ))}
        </div>
        {available.map((tab) => (
          <section
            key={tab}
            id={`settings-panel-${tab}`}
            className="settings-panel"
            role="tabpanel"
            aria-labelledby={`settings-tab-${tab}`}
            tabIndex={0}
            hidden={active !== tab}
          >
            {panels[tab]}
          </section>
        ))}
      </div>
      <div className="settings-feedback" role="status">
        {feedback}
      </div>
    </dialog>
  );
}
