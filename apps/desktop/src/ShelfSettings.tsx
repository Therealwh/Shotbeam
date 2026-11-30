import type { Language } from "./i18n";
import "./Shelf.css";

export type ShelfCorner = "topLeft" | "topRight" | "bottomLeft" | "bottomRight";

interface ShelfPreferences {
  quickShelfEnabled: boolean;
  openEditorAfterCapture: boolean;
  quickShelfDurationMs: number;
  quickShelfCorner: ShelfCorner;
}

const corners: ShelfCorner[] = [
  "topLeft",
  "topRight",
  "bottomLeft",
  "bottomRight",
];
const durations = [3_000, 5_000, 8_000, 15_000, 30_000, 60_000, 0];

const messages = {
  en: {
    title: "Quick Shelf",
    enabled: "Show after capture",
    openEditor: "Open editor after capture outside Game Mode",
    duration: "Auto-dismiss",
    corner: "Screen corner",
    never: "Never",
    seconds: "sec",
    topLeft: "Top left",
    topRight: "Top right",
    bottomLeft: "Bottom left",
    bottomRight: "Bottom right",
  },
  ru: {
    title: "Быстрые действия",
    enabled: "Показывать после снимка",
    openEditor: "Открывать редактор после захвата вне игрового режима",
    duration: "Автозакрытие",
    corner: "Угол экрана",
    never: "Никогда",
    seconds: "сек.",
    topLeft: "Верхний левый",
    topRight: "Верхний правый",
    bottomLeft: "Нижний левый",
    bottomRight: "Нижний правый",
  },
};

export default function ShelfSettings({
  settings,
  disabled,
  onChange,
}: {
  settings: { language: Language } & Partial<ShelfPreferences>;
  disabled: boolean;
  onChange: (change: Partial<ShelfPreferences>) => void;
}) {
  const {
    language,
    quickShelfEnabled = true,
    openEditorAfterCapture = false,
    quickShelfDurationMs = 8_000,
    quickShelfCorner = "bottomRight",
  } = settings;
  const text = messages[language];
  const options = durations.includes(quickShelfDurationMs)
    ? durations
    : [...durations, quickShelfDurationMs];

  return (
    <fieldset className="shelf-settings" disabled={disabled}>
      <legend>{text.title}</legend>
      <label>
        <input
          type="checkbox"
          checked={quickShelfEnabled}
          onChange={(event) =>
            onChange({ quickShelfEnabled: event.currentTarget.checked })
          }
        />
        {text.enabled}
      </label>
      <label>
        <input
          type="checkbox"
          checked={openEditorAfterCapture}
          onChange={(event) =>
            onChange({ openEditorAfterCapture: event.currentTarget.checked })
          }
        />
        {text.openEditor}
      </label>
      <label>
        {text.duration}
        <select
          disabled={!quickShelfEnabled}
          value={quickShelfDurationMs}
          onChange={(event) =>
            onChange({
              quickShelfDurationMs: Number(event.currentTarget.value),
            })
          }
        >
          {options.map((duration) => (
            <option key={duration} value={duration}>
              {duration === 0
                ? text.never
                : `${duration / 1000} ${text.seconds}`}
            </option>
          ))}
        </select>
      </label>
      <label>
        {text.corner}
        <select
          disabled={!quickShelfEnabled}
          value={quickShelfCorner}
          onChange={(event) => {
            const corner = corners.find(
              (value) => value === event.currentTarget.value,
            );
            if (corner) onChange({ quickShelfCorner: corner });
          }}
        >
          {corners.map((corner) => (
            <option key={corner} value={corner}>
              {text[corner]}
            </option>
          ))}
        </select>
      </label>
    </fieldset>
  );
}
