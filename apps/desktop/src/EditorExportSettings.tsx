import { useState } from "react";
import type { Language } from "./i18n";

const copy = {
  en: {
    format: "Export format",
    quality: "Quality",
    rememberTool: "Remember the last annotation tool",
  },
  ru: {
    format: "Формат экспорта",
    quality: "Качество",
    rememberTool: "Запоминать последний инструмент аннотаций",
  },
};

type Format = "png" | "jpeg" | "webp";
const exportPreferencesKey = "shotbeam.editorExport";

type EditorPreferences = {
  format: Format;
  quality: number;
  rememberTool: boolean;
};

function readExportPreferences(): EditorPreferences {
  try {
    const stored = JSON.parse(
      localStorage.getItem(exportPreferencesKey) ?? "null",
    );
    return {
      format:
        stored?.format === "jpeg" || stored?.format === "webp"
          ? stored.format
          : "png",
      quality:
        Number.isInteger(stored?.quality) &&
        stored.quality >= 10 &&
        stored.quality <= 100
          ? stored.quality
          : 90,
      rememberTool: stored?.rememberTool !== false,
    };
  } catch {
    return { format: "png", quality: 90, rememberTool: true };
  }
}

export function useEditorExportPreferences() {
  const [exportPreferences, setExportPreferences] = useState(
    readExportPreferences,
  );
  function updateExportPreferences(change: Partial<typeof exportPreferences>) {
    const next = { ...exportPreferences, ...change };
    setExportPreferences(next);
    try {
      localStorage.setItem(exportPreferencesKey, JSON.stringify(next));
    } catch {
      // Export remains available when preference storage is unavailable.
    }
  }

  return { ...exportPreferences, updateExportPreferences };
}

export function EditorExportFields({
  language,
  exportFormat,
  quality,
  savesToLibrary = false,
  updateExportPreferences,
}: {
  language: Language;
  exportFormat: Format;
  quality: number;
  savesToLibrary?: boolean;
  updateExportPreferences: ReturnType<
    typeof useEditorExportPreferences
  >["updateExportPreferences"];
}) {
  const text = copy[language];
  return (
    <>
      <label>
        {text.format}
        <select
          value={exportFormat}
          disabled={savesToLibrary}
          onChange={(event) =>
            updateExportPreferences({
              format: event.currentTarget.value as Format,
            })
          }
        >
          <option value="png">PNG</option>
          <option value="jpeg">JPEG</option>
          <option value="webp">WebP</option>
        </select>
      </label>
      {exportFormat !== "png" && (
        <label>
          {text.quality}
          <input
            type="range"
            min={10}
            max={100}
            value={quality}
            onChange={(event) =>
              updateExportPreferences({
                quality: event.currentTarget.valueAsNumber,
              })
            }
          />
        </label>
      )}
    </>
  );
}

export function EditorExportSettings({
  language,
  preferences,
}: {
  language: Language;
  preferences: ReturnType<typeof useEditorExportPreferences>;
}) {
  const { format, quality, rememberTool, updateExportPreferences } =
    preferences;
  return (
    <div className="capture-options">
      <EditorExportFields
        language={language}
        exportFormat={format}
        quality={quality}
        updateExportPreferences={updateExportPreferences}
      />
      <label>
        <span>
          <input
            type="checkbox"
            checked={rememberTool}
            onChange={(event) =>
              updateExportPreferences({
                rememberTool: event.currentTarget.checked,
              })
            }
          />{" "}
          {copy[language].rememberTool}
        </span>
      </label>
    </div>
  );
}
