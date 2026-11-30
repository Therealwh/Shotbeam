import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Language } from "./i18n";
import type { Capture, CaptureMetadata } from "./useDesktop";

const labels = {
  en: {
    search: "Search names, filenames, and tags",
    filename: "Filename",
    favorites: "Favorites",
    published: "Previously published",
    game: "Game",
    allGames: "All games",
    sort: "Sort by",
    recent: "Newest first",
    largest: "Largest file first",
    byGame: "By game",
    empty: "No matching captures.",
    name: "Name",
    tags: "Tags (comma-separated)",
    favorite: "Favorite",
    update: "Save details",
    remove: "Delete capture",
    confirm: "Delete this capture and its editable project?",
    cancel: "Cancel",
  },
  ru: {
    search: "Поиск по названию, имени файла и тегам",
    filename: "Имя файла",
    favorites: "Избранное",
    published: "Публиковались",
    game: "Игра",
    allGames: "Все игры",
    sort: "Сортировка",
    recent: "Сначала новые",
    largest: "Сначала большие файлы",
    byGame: "По играм",
    empty: "Подходящих снимков нет.",
    name: "Имя",
    tags: "Теги через запятую",
    favorite: "В избранном",
    update: "Сохранить данные",
    remove: "Удалить снимок",
    confirm: "Удалить снимок и его редактируемый проект?",
    cancel: "Отмена",
  },
};

interface LibraryAction {
  sequence: number;
  occurredAtMs: number;
  affectedCount: number;
  kind:
    | "captureAdded"
    | "metadataChanged"
    | "projectSaved"
    | "captureDeleted"
    | "bulkDeleted"
    | "favoritesChanged"
    | "collectionCreated"
    | "collectionDeleted"
    | "addedToCollection"
    | "removedFromCollection";
}

const activityLabels = {
  en: {
    title: "Recent actions",
    loading: "Loading recent actions…",
    empty: "No recent actions yet.",
    failed: "Could not load recent actions.",
    retry: "Retry",
    actions: {
      captureAdded: "Capture added",
      metadataChanged: "Capture details updated",
      projectSaved: "Editor project saved",
      captureDeleted: "Capture deleted",
      bulkDeleted: "Captures deleted (bulk)",
      favoritesChanged: "Favorites updated",
      collectionCreated: "Collection created",
      collectionDeleted: "Collection deleted",
      addedToCollection: "Added to collection",
      removedFromCollection: "Removed from collection",
    },
  },
  ru: {
    title: "Недавние действия",
    loading: "Загрузка недавних действий…",
    empty: "Недавних действий пока нет.",
    failed: "Не удалось загрузить недавние действия.",
    retry: "Повторить",
    actions: {
      captureAdded: "Снимок добавлен",
      metadataChanged: "Данные снимка обновлены",
      projectSaved: "Проект редактора сохранён",
      captureDeleted: "Снимок удалён",
      bulkDeleted: "Массовое удаление снимков",
      favoritesChanged: "Избранное обновлено",
      collectionCreated: "Коллекция создана",
      collectionDeleted: "Коллекция удалена",
      addedToCollection: "Добавление в коллекцию",
      removedFromCollection: "Удаление из коллекции",
    },
  },
} satisfies Record<
  Language,
  {
    title: string;
    loading: string;
    empty: string;
    failed: string;
    retry: string;
    actions: Record<LibraryAction["kind"], string>;
  }
>;

function RecentLibraryActions({ language }: { language: Language }) {
  const text = activityLabels[language];
  const [open, setOpen] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [actions, setActions] = useState<LibraryAction[]>();
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    if (!open) return;
    let active = true;
    let latest = 0;
    function refresh() {
      if (!active) return;
      const request = ++latest;
      void invoke<LibraryAction[]>("list_recent_library_actions").then(
        (items) => {
          if (active && request === latest) {
            setActions(items);
            setFailed(false);
          }
        },
        () => {
          if (active && request === latest) setFailed(true);
        },
      );
    }
    const subscriptions = [
      "capture-saved",
      "quick-shelf-deleted",
      "library-actions-changed",
    ].map((event) =>
      listen(event, refresh, {
        target: { kind: "WebviewWindow", label: "main" },
      }),
    );
    // Read after subscriptions settle so commits during registration are included.
    void Promise.allSettled(subscriptions).then(refresh);
    return () => {
      active = false;
      for (const subscription of subscriptions) {
        void subscription.then(
          (stop) => stop(),
          () => undefined,
        );
      }
    };
  }, [open, attempt]);

  const dates = new Intl.DateTimeFormat(language, {
    dateStyle: "medium",
    timeStyle: "short",
  });
  const counts = new Intl.NumberFormat(language);
  return (
    <details
      className="library-recent-actions"
      onToggle={(event) => setOpen(event.currentTarget.open)}
    >
      <summary>{text.title}</summary>
      {open &&
        (failed ? (
          <div className="library-actions">
            <p role="alert">{text.failed}</p>
            <button
              type="button"
              className="quiet-button"
              onClick={() => {
                setFailed(false);
                setAttempt((previous) => previous + 1);
              }}
            >
              {text.retry}
            </button>
          </div>
        ) : !actions ? (
          <p role="status">{text.loading}</p>
        ) : actions.length === 0 ? (
          <p>{text.empty}</p>
        ) : (
          <ol className="capture-history">
            {actions.map(({ sequence, kind, affectedCount, occurredAtMs }) => (
              <li key={sequence}>
                <div className="library-recent-action">
                  <span>
                    {text.actions[kind]}
                    {affectedCount > 1 && ` (${counts.format(affectedCount)})`}
                  </span>
                  <time dateTime={new Date(occurredAtMs).toISOString()}>
                    {dates.format(occurredAtMs)}
                  </time>
                </div>
              </li>
            ))}
          </ol>
        ))}
    </details>
  );
}

function captureFilename(id: string) {
  return `capture-${id}.png`;
}

const sortKey = "shotbeam.librarySort";
type LibrarySort = "date" | "size" | "game";

export function useLibrarySort() {
  const [sort, setSort] = useState<LibrarySort>(() => {
    try {
      const saved = localStorage.getItem(sortKey);
      if (saved === "size" || saved === "game") return saved;
    } catch {
      // Use the default when preference storage is unavailable.
    }
    return "date";
  });

  function saveSort(value: LibrarySort) {
    setSort(value);
    try {
      localStorage.setItem(sortKey, value);
    } catch {
      // The current window still honors the preference.
    }
  }

  return [sort, saveSort] as const;
}

export function LibrarySortField({
  language,
  sort,
  onChange,
}: {
  language: Language;
  sort: LibrarySort;
  onChange: (value: LibrarySort) => void;
}) {
  const text = labels[language];
  return (
    <label>
      {text.sort}{" "}
      <select
        value={sort}
        onChange={(event) => {
          const value = event.currentTarget.value;
          if (value === "date" || value === "size" || value === "game")
            onChange(value);
        }}
      >
        <option value="date">{text.recent}</option>
        <option value="size">{text.largest}</option>
        <option value="game">{text.byGame}</option>
      </select>
    </label>
  );
}

export function compareCaptureGames(
  a: Capture,
  b: Capture,
  collator: Intl.Collator,
) {
  if (!a.gameName) return b.gameName ? 1 : 0;
  if (!b.gameName) return -1;
  return collator.compare(a.gameName, b.gameName);
}

export function Library({
  items,
  publishedIds,
  selection,
  language,
  sort,
  onSortChange,
  onSelect,
  onUpdate,
  onRemove,
}: {
  items: Capture[];
  publishedIds?: ReadonlySet<string>;
  selection?: string;
  language: Language;
  sort: LibrarySort;
  onSortChange: (sort: LibrarySort) => void;
  onSelect: (id: string) => void;
  onUpdate: (id: string, metadata: CaptureMetadata) => Promise<void>;
  onRemove: (id: string) => Promise<void>;
}) {
  const text = labels[language];
  const [query, setQuery] = useState("");
  const [favorites, setFavorites] = useState(false);
  const [publishedOnly, setPublishedOnly] = useState(false);
  const [gameFilter, setGameFilter] = useState("");
  const [confirm, setConfirm] = useState<string>();
  const selected = items.find((capture) => capture.id === selection);
  const games = new Set<string>();
  for (const { gameName } of items) {
    if (gameName) games.add(gameName);
  }
  const gameOptions = Array.from(games).sort((a, b) =>
    a.localeCompare(b, language),
  );
  const activeGame = games.has(gameFilter) ? gameFilter : "";
  const normalized = query.trim().toLocaleLowerCase(language);
  const visible = items.filter(
    ({ id, favorite, gameName, name, tags }) =>
      (!activeGame || gameName === activeGame) &&
      (!favorites || favorite) &&
      (!publishedOnly || !publishedIds || publishedIds.has(id)) &&
      [name ?? "", captureFilename(id), ...tags].some((value) =>
        value.toLocaleLowerCase(language).includes(normalized),
      ),
  );
  if (sort === "size") visible.sort((a, b) => b.byteLen - a.byteLen);
  if (sort === "game") {
    const collator = new Intl.Collator(language);
    // A stable sort keeps the library's newest-first order within each game.
    visible.sort((a, b) => compareCaptureGames(a, b, collator));
  }
  const sizes = new Intl.NumberFormat(language, { maximumFractionDigits: 1 });
  const dates = new Intl.DateTimeFormat(language, {
    dateStyle: "medium",
    timeStyle: "short",
  });

  return (
    <>
      <div className="library-filters">
        <input
          type="search"
          aria-label={text.search}
          placeholder={text.search}
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
        {gameOptions.length > 0 && (
          <label>
            {text.game}{" "}
            <select
              value={activeGame}
              onChange={(event) => setGameFilter(event.target.value)}
            >
              <option value="">{text.allGames}</option>
              {gameOptions.map((game) => (
                <option key={game} value={game}>
                  {game}
                </option>
              ))}
            </select>
          </label>
        )}
        <LibrarySortField
          language={language}
          sort={sort}
          onChange={onSortChange}
        />
        <label>
          <input
            type="checkbox"
            checked={favorites}
            onChange={(event) => setFavorites(event.target.checked)}
          />{" "}
          {text.favorites}
        </label>
        {publishedIds && (
          <label>
            <input
              type="checkbox"
              checked={publishedOnly}
              onChange={(event) => setPublishedOnly(event.target.checked)}
            />{" "}
            {text.published}
          </label>
        )}
      </div>
      {visible.length ? (
        <ul className="capture-history">
          {visible.map((capture) => (
            <li key={capture.id}>
              <button
                type="button"
                className="history-entry"
                aria-pressed={selection === capture.id}
                onClick={() => {
                  setConfirm(undefined);
                  onSelect(capture.id);
                }}
              >
                <span>
                  {capture.favorite && "★ "}
                  {capture.name || dates.format(capture.createdAtMs)}
                  {capture.gameName && <> · {capture.gameName}</>}
                </span>
                <span>
                  {capture.width} × {capture.height} ·{" "}
                  {sizes.format(capture.byteLen / 1024)}{" "}
                  {language === "ru" ? "КиБ" : "KiB"}
                </span>
              </button>
            </li>
          ))}
        </ul>
      ) : (
        <p>{text.empty}</p>
      )}
      {selected && (
        <form
          className="library-editor"
          key={selected.id}
          onSubmit={(event) => {
            event.preventDefault();
            const form = new FormData(event.currentTarget);
            void onUpdate(selected.id, {
              name: String(form.get("name") ?? "").trim() || null,
              tags: String(form.get("tags") ?? "")
                .split(",")
                .map((tag) => tag.trim())
                .filter(Boolean),
              favorite: form.has("favorite"),
            });
          }}
        >
          <p>
            {text.filename} <code>{captureFilename(selected.id)}</code>
          </p>
          <label>
            {text.name}
            <input
              name="name"
              defaultValue={selected.name ?? ""}
              maxLength={120}
            />
          </label>
          <label>
            {text.tags}
            <input
              name="tags"
              defaultValue={selected.tags.join(", ")}
              maxLength={512}
            />
          </label>
          <label>
            <input
              name="favorite"
              type="checkbox"
              defaultChecked={selected.favorite}
            />{" "}
            {text.favorite}
          </label>
          <div className="library-actions">
            <button className="quiet-button">{text.update}</button>
            <button
              type="button"
              className="quiet-button"
              onClick={() => setConfirm(selected.id)}
            >
              {text.remove}
            </button>
          </div>
          {confirm === selected.id && (
            <div role="alert">
              <p>{text.confirm}</p>
              <button
                type="button"
                className="quiet-button"
                onClick={() => {
                  setConfirm(undefined);
                  void onRemove(selected.id);
                }}
              >
                {text.remove}
              </button>
              <button
                type="button"
                className="quiet-button"
                onClick={() => setConfirm(undefined)}
              >
                {text.cancel}
              </button>
            </div>
          )}
        </form>
      )}
      <RecentLibraryActions language={language} />
    </>
  );
}
