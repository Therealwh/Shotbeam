import { useEffect, useId, useRef, useState } from "react";
import type { Language } from "./i18n";
import type { Capture } from "./useDesktop";

export interface CaptureCollection {
  id: string;
  name: string;
  captureIds: string[];
}

type CollectionBatch = {
  kind: "addToCollection" | "removeFromCollection";
  collectionId: string;
  captureIds: string[];
};

export type CaptureBatchAction =
  | CollectionBatch
  | { kind: "setFavorite"; favorite: boolean; captureIds: string[] }
  | { kind: "delete"; captureIds: string[] };

export interface CollectionsProps {
  items: Capture[];
  collections: CaptureCollection[];
  language: Language;
  // Callbacks resolve after a successful mutation and reject on failure.
  onCreateCollection: (name: string) => Promise<void>;
  onDeleteCollection: (collectionId: string) => Promise<void>;
  onBatchAction: (action: CaptureBatchAction) => Promise<void>;
}

const labels = {
  en: {
    heading: "Collections",
    name: "New collection name",
    create: "Create collection",
    view: "Show captures from",
    all: "All captures",
    deleteCollection: "Delete collection only",
    empty: "No captures in this view.",
    selectAll: "Select all shown",
    clear: "Clear selection",
    selected: (count: number) => `${count} selected`,
    destination: "Add to collection",
    choose: "Choose a collection",
    add: "Add selected",
    remove: "Remove selected from this collection",
    favorite: "Mark as favorites",
    unfavorite: "Remove from favorites",
    delete: "Delete selected captures…",
    confirm: (count: number) => `Permanently delete ${count} selected?`,
    consequence:
      "The listed captures and their editable projects will be deleted from the library and all collections.",
    confirmDelete: "Permanently delete",
    cancel: "Cancel",
    failed:
      "The action failed. Refresh the library if the selection is out of date, then try again.",
  },
  ru: {
    heading: "Коллекции",
    name: "Название новой коллекции",
    create: "Создать коллекцию",
    view: "Показать снимки из",
    all: "Все снимки",
    deleteCollection: "Удалить только коллекцию",
    empty: "Здесь нет снимков.",
    selectAll: "Выбрать все показанные",
    clear: "Снять выбор",
    selected: (count: number) => `Выбрано: ${count}`,
    destination: "Добавить в коллекцию",
    choose: "Выберите коллекцию",
    add: "Добавить выбранные",
    remove: "Убрать выбранные из этой коллекции",
    favorite: "Добавить в избранное",
    unfavorite: "Убрать из избранного",
    delete: "Удалить выбранные снимки…",
    confirm: (count: number) =>
      `Удалить безвозвратно выбранные снимки (${count})?`,
    consequence:
      "Перечисленные снимки и их редактируемые проекты будут удалены из библиотеки и всех коллекций.",
    confirmDelete: "Удалить безвозвратно",
    cancel: "Отмена",
    failed:
      "Не удалось выполнить действие. Если выбор устарел, обновите библиотеку и повторите попытку.",
  },
};

export function Collections({
  items,
  collections,
  language,
  onCreateCollection,
  onDeleteCollection,
  onBatchAction,
}: CollectionsProps) {
  const text = labels[language];
  const headingId = useId();
  const dialogId = useId();
  const consequenceId = useId();
  const dialog = useRef<HTMLDialogElement>(null);
  const [name, setName] = useState("");
  const [viewId, setViewId] = useState("");
  const [destinationId, setDestinationId] = useState("");
  const [selection, setSelection] = useState<string[]>([]);
  const [pendingDelete, setPendingDelete] =
    useState<{ id: string; label: string }[]>();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const view = collections.find(({ id }) => id === viewId);
  const destination = collections.find(({ id }) => id === destinationId);
  const viewCaptureIds = view && new Set(view.captureIds);
  const visible = viewCaptureIds
    ? items.filter(({ id }) => viewCaptureIds.has(id))
    : items;
  const selectedIds = new Set(selection);
  const selected = visible.filter(({ id }) => selectedIds.has(id));
  const captureIds = selected.map(({ id }) => id);
  const dates = new Intl.DateTimeFormat(language, {
    dateStyle: "medium",
    timeStyle: "medium",
  });
  const captureLabel = ({ name, createdAtMs, width, height }: Capture) =>
    `${name || dates.format(createdAtMs)} · ${width} × ${height}`;

  useEffect(() => {
    const element = dialog.current;
    if (pendingDelete && element && !element.open) element.showModal();
  }, [pendingDelete]);

  async function run(operation: () => Promise<void>) {
    setBusy(true);
    setFailed(false);
    try {
      await operation();
    } catch {
      setFailed(true);
    } finally {
      setBusy(false);
    }
  }

  function closeDelete() {
    dialog.current?.close();
    setPendingDelete(undefined);
    setFailed(false);
  }

  function batch(action: CaptureBatchAction) {
    void run(async () => {
      await onBatchAction(action);
      setSelection([]);
      if (action.kind === "delete") closeDelete();
    });
  }

  function options() {
    return collections.map(({ id, name, captureIds }) => (
      <option key={id} value={id}>
        {name} ({captureIds.length})
      </option>
    ));
  }

  return (
    <section className="library-editor" aria-labelledby={headingId}>
      <h2 id={headingId}>{text.heading}</h2>
      <form
        className="library-actions"
        onSubmit={(event) => {
          event.preventDefault();
          if (busy || !name.trim()) return;
          void run(async () => {
            await onCreateCollection(name.trim());
            setName("");
          });
        }}
      >
        <input
          aria-label={text.name}
          placeholder={text.name}
          value={name}
          maxLength={256}
          disabled={busy}
          onChange={(event) => setName(event.target.value)}
        />
        <button
          type="submit"
          className="quiet-button"
          disabled={busy || !name.trim()}
        >
          {text.create}
        </button>
      </form>
      <div className="capture-options">
        <label>
          {text.view}
          <select
            value={view?.id ?? ""}
            disabled={busy}
            onChange={(event) => {
              setViewId(event.target.value);
              setSelection([]);
            }}
          >
            <option value="">{text.all}</option>
            {options()}
          </select>
        </label>
        {view && (
          <button
            type="button"
            className="quiet-button"
            disabled={busy}
            onClick={() => {
              void run(async () => {
                await onDeleteCollection(view.id);
                setViewId("");
                setSelection([]);
              });
            }}
          >
            {text.deleteCollection}
          </button>
        )}
      </div>
      {visible.length ? (
        <>
          <div className="library-actions">
            <button
              type="button"
              className="quiet-button"
              disabled={busy || selected.length === visible.length}
              onClick={() => setSelection(visible.map(({ id }) => id))}
            >
              {text.selectAll}
            </button>
            <button
              type="button"
              className="quiet-button"
              disabled={busy || !selected.length}
              onClick={() => setSelection([])}
            >
              {text.clear}
            </button>
            <output>{text.selected(selected.length)}</output>
          </div>
          <ul className="capture-history">
            {visible.map((capture) => (
              <li key={capture.id}>
                <label
                  className="history-entry"
                  style={{ justifyContent: "flex-start", alignItems: "center" }}
                >
                  <input
                    type="checkbox"
                    checked={selectedIds.has(capture.id)}
                    disabled={busy}
                    onChange={(event) => {
                      const checked = event.target.checked;
                      setSelection((ids) =>
                        checked
                          ? [...ids, capture.id]
                          : ids.filter((id) => id !== capture.id),
                      );
                    }}
                  />
                  <span>
                    {capture.favorite && <span aria-hidden="true">★ </span>}
                    {captureLabel(capture)}
                  </span>
                </label>
              </li>
            ))}
          </ul>
        </>
      ) : (
        <p>{text.empty}</p>
      )}
      {!!selected.length && (
        <>
          {collections.length > 0 && (
            <div className="capture-options">
              <label>
                {text.destination}
                <select
                  value={destination?.id ?? ""}
                  disabled={busy}
                  onChange={(event) => setDestinationId(event.target.value)}
                >
                  <option value="">{text.choose}</option>
                  {options()}
                </select>
              </label>
              <button
                type="button"
                className="quiet-button"
                disabled={busy || !destination}
                onClick={() =>
                  destination &&
                  batch({
                    kind: "addToCollection",
                    collectionId: destination.id,
                    captureIds,
                  })
                }
              >
                {text.add}
              </button>
              {view && (
                <button
                  type="button"
                  className="quiet-button"
                  disabled={busy}
                  onClick={() =>
                    batch({
                      kind: "removeFromCollection",
                      collectionId: view.id,
                      captureIds,
                    })
                  }
                >
                  {text.remove}
                </button>
              )}
            </div>
          )}
          <div className="library-actions">
            <button
              type="button"
              className="quiet-button"
              disabled={busy || selected.every(({ favorite }) => favorite)}
              onClick={() =>
                batch({ kind: "setFavorite", favorite: true, captureIds })
              }
            >
              {text.favorite}
            </button>
            <button
              type="button"
              className="quiet-button"
              disabled={busy || !selected.some(({ favorite }) => favorite)}
              onClick={() =>
                batch({ kind: "setFavorite", favorite: false, captureIds })
              }
            >
              {text.unfavorite}
            </button>
            <button
              type="button"
              className="quiet-button"
              disabled={busy}
              onClick={() => {
                setFailed(false);
                setPendingDelete(
                  selected.map((capture) => ({
                    id: capture.id,
                    label: captureLabel(capture),
                  })),
                );
              }}
            >
              {text.delete}
            </button>
          </div>
        </>
      )}
      {failed && !pendingDelete && <p role="alert">{text.failed}</p>}
      <dialog
        ref={dialog}
        aria-labelledby={dialogId}
        aria-describedby={consequenceId}
        style={{
          maxWidth: "min(34rem, calc(100% - 2rem))",
          background: "var(--surface)",
          color: "var(--ink)",
          border: "1px solid var(--line)",
          borderRadius: 8,
        }}
        onCancel={(event) => {
          event.preventDefault();
          if (!busy) closeDelete();
        }}
      >
        {pendingDelete && (
          <>
            <h2 id={dialogId}>{text.confirm(pendingDelete.length)}</h2>
            <p id={consequenceId}>{text.consequence}</p>
            <ul className="capture-history">
              {pendingDelete.map(({ id, label }) => (
                <li key={id}>{label}</li>
              ))}
            </ul>
            {failed && <p role="alert">{text.failed}</p>}
            <div className="library-actions">
              <button
                type="button"
                className="quiet-button"
                disabled={busy}
                onClick={closeDelete}
              >
                {text.cancel}
              </button>
              <button
                type="button"
                className="quiet-button"
                disabled={busy}
                onClick={() =>
                  batch({
                    kind: "delete",
                    captureIds: pendingDelete.map(({ id }) => id),
                  })
                }
              >
                {text.confirmDelete}
              </button>
            </div>
          </>
        )}
      </dialog>
    </section>
  );
}
