import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  EditorExportFields,
  type useEditorExportPreferences,
} from "./EditorExportSettings";
import { CloudPanel } from "./CloudPanel";
import { Editor, type EditorProject } from "./editor";
import type { Language } from "./i18n";
import type { Capture } from "./useDesktop";

const copy = {
  en: {
    fullscreen: "Full screen",
    exitFullscreen: "Exit full screen",
    fullscreenFailed: "Could not change full-screen mode.",
    action: "When saving",
    file: "Export to file",
    clipboard: "Copy image",
    project: "Keep editable project",
    library: "Save edited PNG to library",
    publish: "Prepare edited PNG for publication",
    publishOriginal: "Prepare original PNG for publication",
    closePublishing: "Close publishing",
    saved: "Saved",
    failed: "Could not finish saving the screenshot.",
  },
  ru: {
    fullscreen: "На весь экран",
    exitFullscreen: "Выйти из полноэкранного режима",
    fullscreenFailed: "Не удалось изменить полноэкранный режим.",
    action: "Действие при сохранении",
    file: "Экспортировать в файл",
    clipboard: "Копировать изображение",
    project: "Сохранить проект",
    library: "Сохранить обработанный PNG в библиотеку",
    publish: "Подготовить обработанный PNG к публикации",
    publishOriginal: "Подготовить исходный PNG к публикации",
    closePublishing: "Закрыть публикацию",
    saved: "Сохранено",
    failed: "Не удалось сохранить снимок.",
  },
};

type Destination = "file" | "clipboard" | "project" | "library" | "publish";

export function EditorWorkspace({
  id,
  url,
  language,
  initialProject,
  preferences,
  onClose,
}: {
  id: string;
  url: string;
  language: Language;
  initialProject?: EditorProject;
  preferences: ReturnType<typeof useEditorExportPreferences>;
  onClose: () => void;
}) {
  const text = copy[language];
  const { format, quality, rememberTool, updateExportPreferences } =
    preferences;
  const [destination, setDestination] = useState<Destination>("file");
  const [notice, setNotice] = useState("");
  const [publishing, setPublishing] = useState<string>();
  const [fullscreen, setFullscreen] = useState(false);
  const [fullscreenError, setFullscreenError] = useState(false);
  const workspace = useRef<HTMLDivElement>(null);
  const savesToLibrary = destination === "library" || destination === "publish";
  const exportFormat = savesToLibrary ? "png" : format;

  useEffect(() => {
    function syncFullscreen() {
      setFullscreen(document.fullscreenElement === workspace.current);
    }
    document.addEventListener("fullscreenchange", syncFullscreen);
    return () =>
      document.removeEventListener("fullscreenchange", syncFullscreen);
  }, []);

  async function toggleFullscreen() {
    const element = workspace.current;
    if (!element) return;
    setFullscreenError(false);
    try {
      if (document.fullscreenElement === element)
        await document.exitFullscreen();
      else await element.requestFullscreen();
    } catch {
      setFullscreenError(true);
    }
  }

  async function save(blob: Blob, project: EditorProject) {
    setNotice("");
    try {
      const projectArgs = { id, document: JSON.stringify(project) };
      if (destination === "publish") {
        await invoke("save_capture_project", projectArgs);
        const capture = await invoke<Capture>(
          "save_edited_capture",
          await blob.arrayBuffer(),
          { headers: { "x-shotbeam-format": "png" } },
        );
        setPublishing(capture.id);
      } else {
        if (destination !== "project") {
          const command =
            destination === "clipboard"
              ? "copy_export"
              : destination === "library"
                ? "save_edited_capture"
                : "save_native_export";
          const saved = await invoke<boolean | Capture | null>(
            command,
            await blob.arrayBuffer(),
            { headers: { "x-shotbeam-format": exportFormat } },
          );
          if (saved === false) return;
        }
        await invoke("save_capture_project", projectArgs);
      }
      setNotice(text.saved);
    } catch {
      setNotice(text.failed);
      throw new Error(text.failed);
    }
  }

  return (
    <div className="editor-workspace" ref={workspace}>
      <div className="capture-options editor-export-options">
        {document.fullscreenEnabled && (
          <button
            type="button"
            className="quiet-button"
            aria-pressed={fullscreen}
            onClick={() => void toggleFullscreen()}
          >
            {fullscreen ? text.exitFullscreen : text.fullscreen}
          </button>
        )}
        {fullscreenError && <span role="alert">{text.fullscreenFailed}</span>}
        <button
          type="button"
          className="quiet-button"
          onClick={() => setPublishing(id)}
        >
          {text.publishOriginal}
        </button>
        <label>
          {text.action}
          <select
            value={destination}
            onChange={(event) =>
              setDestination(event.target.value as Destination)
            }
          >
            <option value="file">{text.file}</option>
            <option value="clipboard">{text.clipboard}</option>
            <option value="project">{text.project}</option>
            <option value="library">{text.library}</option>
            <option value="publish">{text.publish}</option>
          </select>
        </label>
        <EditorExportFields
          language={language}
          exportFormat={exportFormat}
          quality={quality}
          savesToLibrary={savesToLibrary}
          updateExportPreferences={updateExportPreferences}
        />
        <span role="status">{notice}</span>
      </div>
      <Editor
        sourceUrl={url}
        language={language}
        initialProject={initialProject}
        rememberTool={rememberTool}
        format={exportFormat}
        quality={quality / 100}
        onSave={save}
        onClose={onClose}
      />
      {publishing && (
        <CloudPanel
          key={publishing}
          id={publishing}
          language={language}
          dismiss={{
            label: text.closePublishing,
            close: () => setPublishing(undefined),
          }}
        />
      )}
    </div>
  );
}
