import { useId, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Language } from "./i18n";

const MAX_QUERY_BYTES = 256;

const messages = {
  en: {
    title: "Smart Search",
    help: "Search text you chose to save from screenshots. Saved text stays on this device.",
    query: "Recognized text",
    search: "Search",
    searching: "Searching saved text…",
    empty: "No screenshots match this text.",
    invalidQuery:
      "Enter a search term up to 256 UTF-8 bytes without control characters.",
    searchFailed: "Could not search saved text. Try again.",
    clear: "Clear all saved text",
    confirm:
      "Remove saved text from Smart Search for all screenshots? The screenshots will be kept.",
    cancel: "Cancel",
    clearing: "Clearing saved text…",
    cleared: "All saved text cleared.",
    clearFailed: "Could not clear saved text. Try again.",
  },
  ru: {
    title: "Умный поиск",
    help: "Ищите текст, который вы сохранили со снимков экрана. Он хранится на этом устройстве.",
    query: "Распознанный текст",
    search: "Найти",
    searching: "Ищем по сохранённому тексту…",
    empty: "Нет снимков с таким текстом.",
    invalidQuery:
      "Введите запрос до 256 байт в UTF-8 без управляющих символов.",
    searchFailed: "Не удалось выполнить поиск. Попробуйте ещё раз.",
    clear: "Очистить весь сохранённый текст",
    confirm:
      "Удалить из поиска сохранённый текст всех снимков? Сами снимки сохранятся.",
    cancel: "Отмена",
    clearing: "Удаляем сохранённый текст…",
    cleared: "Весь сохранённый текст удалён.",
    clearFailed: "Не удалось удалить сохранённый текст. Попробуйте ещё раз.",
  },
};

type OcrSearchHit = {
  id: string;
  createdAtMs: number;
  name: string | null;
};

type SearchState =
  | { kind: "idle" }
  | { kind: "results"; hits: OcrSearchHit[] }
  | {
      kind:
        | "searching"
        | "invalidQuery"
        | "searchFailed"
        | "clearing"
        | "cleared"
        | "clearFailed";
    };

export function SmartSearch({
  language,
  visible,
  onSelect,
}: {
  language: Language;
  visible: boolean;
  onSelect: (id: string) => void;
}) {
  const copy = messages[language];
  const queryId = useId();
  const [query, setQuery] = useState("");
  const [state, setState] = useState<SearchState>({ kind: "idle" });
  const [confirmClear, setConfirmClear] = useState(false);
  if (!visible && confirmClear) setConfirmClear(false);
  const pending = state.kind === "searching" || state.kind === "clearing";
  const dates = new Intl.DateTimeFormat(language, {
    dateStyle: "medium",
    timeStyle: "medium",
  });

  async function search() {
    if (pending || confirmClear) return;
    if (
      !query.trim() ||
      new TextEncoder().encode(query).length > MAX_QUERY_BYTES
    ) {
      setState({ kind: "invalidQuery" });
      return;
    }
    setState({ kind: "searching" });
    try {
      const hits = await invoke<OcrSearchHit[]>("search_ocr", { query });
      setState({ kind: "results", hits });
    } catch (error) {
      setState({
        kind: error === "invalidOcrQuery" ? "invalidQuery" : "searchFailed",
      });
    }
  }

  async function clear() {
    if (pending || !confirmClear) return;
    setConfirmClear(false);
    setState({ kind: "clearing" });
    try {
      await invoke<void>("clear_ocr_text", { id: null });
      setQuery("");
      setState({ kind: "cleared" });
    } catch {
      setState({ kind: "clearFailed" });
    }
  }

  return (
    <details className="cloud-panel" open>
      <summary>{copy.title}</summary>
      <p>{copy.help}</p>
      <form
        role="search"
        aria-label={copy.title}
        className="library-filters"
        onSubmit={(event) => {
          event.preventDefault();
          void search();
        }}
      >
        <label htmlFor={queryId}>{copy.query}</label>
        <input
          id={queryId}
          type="search"
          autoComplete="off"
          spellCheck={false}
          value={query}
          maxLength={MAX_QUERY_BYTES}
          disabled={pending || confirmClear}
          onChange={(event) => {
            setQuery(event.target.value);
            setState({ kind: "idle" });
          }}
        />
        <button
          className="quiet-button"
          type="submit"
          disabled={pending || confirmClear || !query.trim()}
        >
          {copy.search}
        </button>
      </form>
      <div role="status">
        {state.kind === "results"
          ? !state.hits.length && copy.empty
          : state.kind !== "idle" && copy[state.kind]}
      </div>
      {state.kind === "results" && state.hits.length > 0 && (
        <ul className="capture-history">
          {state.hits.map(({ id, name, createdAtMs }) => (
            <li key={id}>
              <button
                className="history-entry"
                type="button"
                disabled={confirmClear}
                onClick={() => onSelect(id)}
              >
                <span>{name || dates.format(createdAtMs)}</span>
                {name && <span>{dates.format(createdAtMs)}</span>}
              </button>
            </li>
          ))}
        </ul>
      )}
      {confirmClear ? (
        <div>
          <p role="alert">{copy.confirm}</p>
          <div className="library-actions">
            <button
              className="quiet-button"
              type="button"
              onClick={() => void clear()}
            >
              {copy.clear}
            </button>
            <button
              className="quiet-button"
              type="button"
              onClick={() => setConfirmClear(false)}
            >
              {copy.cancel}
            </button>
          </div>
        </div>
      ) : (
        <button
          className="quiet-button"
          type="button"
          disabled={pending}
          onClick={() => setConfirmClear(true)}
        >
          {copy.clear}
        </button>
      )}
    </details>
  );
}
