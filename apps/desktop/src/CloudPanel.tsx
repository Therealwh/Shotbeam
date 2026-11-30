import { useEffect, useRef, useState } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import type { Language } from "./i18n";

interface ShareCapabilities {
  expiry: boolean;
  password_protection: boolean;
  comparison: boolean;
}

export type ComparisonShareSources = readonly [
  { id: string; label: string },
  { id: string; label: string },
];

interface PublicationEntry {
  publication: {
    share_id: string;
    upload_id: string;
    local_id: string;
    comparison_right?: { local_id: string; upload_id: string };
    created_at_ms: number;
    expires_at: string | null;
    revoked_at_ms: number | null;
  };
  link: {
    url: string;
    download_url?: string;
    password_protected: boolean;
  } | null;
  saved: boolean;
}

interface PublicationHistory {
  entries: PublicationEntry[];
  storageUnavailable: boolean;
}

interface AccountStatus {
  signedIn: boolean;
  accountId: string | null;
}

const accountEvents = new EventTarget();

function originScope(origin: string) {
  try {
    return new URL(origin.trim()).origin;
  } catch {
    return origin.trim();
  }
}

interface UploadAttempt {
  id: string;
  ready: boolean;
  cancelling: boolean;
  cancelFailed: boolean;
}

const messages = {
  en: {
    title: "Publishing",
    origin: "Server origin",
    connect: "Check server",
    connected: "Shotbeam API v1 is available.",
    email: "Email",
    password: "Password",
    login: "Sign in",
    register: "Create account",
    logout: "Sign out",
    upload: "Upload original PNG",
    uploading: "Uploading original PNG…",
    uploaded: "Original PNG uploaded privately. You can now create a link.",
    cancelUpload: "Cancel upload",
    cancelling: "Cancelling upload…",
    uploadCancelled:
      "Upload cancelled on this device. The server may already have saved the original. Retrying the same capture reuses the upload key.",
    cancelFailed: "Could not cancel the upload. Try cancelling again.",
    comparisonTitle: "Interactive comparison",
    comparisonUnsupported:
      "This server does not support interactive comparison links.",
    leftSource: "Left source",
    rightSource: "Right source",
    comparisonConsent:
      "Upload both listed originals privately to the selected server. Anyone with the resulting link can view both images.",
    uploadBoth: "Upload both originals",
    uploadRemaining: "Retry upload",
    bothUploaded:
      "Both originals are uploaded privately. You can now create a link.",
    publish: "Create link",
    expires: "Expires on (optional, local time)",
    expiresOn: "Expires on",
    linkPassword: "Link password (optional, 12–72 UTF-8 bytes)",
    passwordProtected: "Password protected. Send the password separately.",
    invalidShareExpiry: "Choose a future expiry time.",
    invalidSharePassword:
      "Use 12–72 UTF-8 bytes without line breaks for the link password.",
    copyLink: "Copy link",
    copied: "Share link copied.",
    clipboardFailed:
      "Could not copy the link. Select and copy the share URL manually.",
    select: "Select a local capture first.",
    private: "Anyone with the resulting link can download this image.",
    revoke: "Revoke link",
    revoked: "Link revoked.",
    share: "Share URL",
    download: "Download URL",
    requestFailed: "The request failed. Try again.",
    invalidOrigin: "Enter an HTTPS server origin.",
    incompatibleServer: "The server does not support the required API.",
    signInRequired: "Sign in to continue.",
    rejected:
      "The server rejected the request. Check the input and server limits.",
    storageFailed: "Could not read the local capture.",
    history: "Publication history",
    historySignInRequired:
      "Sign in to create links or manage your publication history.",
    historyUnavailable:
      "Could not read or update publication history on this device.",
    historyNotSaved:
      "This change could not be saved. The history may be incomplete after restarting.",
    historyEmpty: "No links created on this device for this account.",
    reloadHistory: "Refresh history",
    sessionLinks:
      "Copy your URLs before signing out or closing Shotbeam. History keeps the controls to revoke links.",
    linkUnavailable: "URL only available in the session that created it.",
    localCapture: "Capture",
    createdOn: "Created on",
    revokedOn: "Revoked on",
    localDeletion:
      "Deleting a local capture leaves its published links online. Revoke them here.",
  },
  ru: {
    title: "Публикация",
    origin: "Адрес сервера",
    connect: "Проверить сервер",
    connected: "Shotbeam API v1 доступен.",
    email: "Электронная почта",
    password: "Пароль",
    login: "Войти",
    register: "Создать аккаунт",
    logout: "Выйти",
    upload: "Загрузить исходный PNG",
    uploading: "Загрузка исходного PNG…",
    uploaded:
      "Исходный PNG загружен в закрытое хранилище. Теперь можно создать ссылку.",
    cancelUpload: "Отменить загрузку",
    cancelling: "Отмена загрузки…",
    uploadCancelled:
      "Загрузка отменена на этом устройстве. Сервер мог уже сохранить файл. При повторной загрузке того же снимка будет использован прежний ключ.",
    cancelFailed: "Не удалось отменить загрузку. Попробуйте ещё раз.",
    comparisonTitle: "Интерактивное сравнение",
    comparisonUnsupported:
      "Этот сервер не поддерживает ссылки на интерактивные сравнения.",
    leftSource: "Левый снимок",
    rightSource: "Правый снимок",
    comparisonConsent:
      "Загрузить оба указанных оригинала в закрытое хранилище выбранного сервера. Любой, у кого есть созданная ссылка, сможет просмотреть оба снимка.",
    uploadBoth: "Загрузить оба оригинала",
    uploadRemaining: "Повторить загрузку",
    bothUploaded:
      "Оба оригинала загружены в закрытое хранилище. Теперь можно создать ссылку.",
    publish: "Создать ссылку",
    expires: "Срок действия (необязательно, местное время)",
    expiresOn: "Действует до",
    linkPassword: "Пароль ссылки (необязательно, 12–72 байта UTF-8)",
    passwordProtected: "Ссылка защищена паролем. Передайте пароль отдельно.",
    invalidShareExpiry: "Укажите время окончания в будущем.",
    invalidSharePassword:
      "Пароль ссылки должен содержать 12–72 байта UTF-8 без переносов строк.",
    copyLink: "Копировать ссылку",
    copied: "Ссылка скопирована.",
    clipboardFailed:
      "Не удалось скопировать ссылку. Выделите и скопируйте её вручную.",
    select: "Сначала выберите локальный снимок.",
    private: "Скачать снимок сможет любой, у кого есть ссылка.",
    revoke: "Отозвать ссылку",
    revoked: "Ссылка отозвана.",
    share: "Ссылка на снимок",
    download: "Ссылка для скачивания",
    requestFailed: "Запрос не выполнен. Попробуйте снова.",
    invalidOrigin: "Введите HTTPS-адрес сервера.",
    incompatibleServer: "Сервер не поддерживает необходимый API.",
    signInRequired: "Войдите, чтобы продолжить.",
    rejected: "Сервер отклонил запрос. Проверьте данные и ограничения сервера.",
    storageFailed: "Не удалось прочитать локальный снимок.",
    history: "История публикаций",
    historySignInRequired:
      "Войдите, чтобы создавать ссылки и управлять историей публикаций.",
    historyUnavailable:
      "Не удалось прочитать или обновить историю публикаций на этом устройстве.",
    historyNotSaved:
      "Не удалось сохранить изменение. После перезапуска история может быть неполной.",
    historyEmpty: "На этом устройстве ещё нет ссылок для этого аккаунта.",
    reloadHistory: "Обновить историю",
    sessionLinks:
      "Скопируйте ссылки до выхода из аккаунта или закрытия Shotbeam. Позже их можно будет отозвать в истории.",
    linkUnavailable:
      "Адрес доступен только в сеансе, в котором была создана ссылка.",
    localCapture: "Снимок",
    createdOn: "Создана",
    revokedOn: "Отозвана",
    localDeletion:
      "После удаления локального снимка опубликованные ссылки остаются доступными. Их можно отозвать здесь.",
  },
};

export function CloudPanel({
  id,
  language,
  initialOpen,
  comparison,
  dismiss,
}: {
  id?: string;
  language: Language;
  initialOpen?: boolean;
  comparison?: ComparisonShareSources;
  dismiss?: { label: string; close: () => void };
}) {
  const text = messages[language];
  const [origin, setOrigin] = useState(
    () => localStorage.getItem("shotbeam.server") ?? "",
  );
  const [capabilities, setCapabilities] = useState<ShareCapabilities>();
  const [account, setAccount] = useState<AccountStatus>({
    signedIn: false,
    accountId: null,
  });
  const { signedIn, accountId } = account;
  const scope = originScope(origin);
  const [busy, setBusy] = useState(false);
  const running = useRef(false);
  const accountRevision = useRef(0);
  const [notice, setNotice] = useState<keyof typeof text>();
  const [uploaded, setUploaded] = useState<Map<string, string>>(
    () => new Map(),
  );
  const [history, setHistory] = useState<PublicationHistory>();
  const [openShare, setOpenShare] = useState<string>();
  const uploadKeys = useRef(new Map<string, string>());
  const [attempt, setAttempt] = useState<UploadAttempt>();
  const cancelRequested = useRef<string | undefined>(undefined);
  const selectedIds =
    comparison?.map((source) => source.id) ?? (id ? [id] : []);
  const receiptKey = (localId: string) =>
    JSON.stringify([scope, accountId, localId]);
  const allUploaded =
    selectedIds.length > 0 &&
    selectedIds.every((localId) => uploaded.has(receiptKey(localId)));
  const supportsSelection = !comparison || capabilities?.comparison === true;
  const canPublish =
    !busy && Boolean(accountId) && allUploaded && supportsSelection;
  const dialog = useRef<HTMLDialogElement>(null);
  const modal = Boolean(dismiss);
  useEffect(() => {
    if (!modal) return;
    const element = dialog.current;
    if (element && !element.open) element.showModal();
    return () => element?.close();
  }, [modal]);

  function changeOrigin(value: string) {
    accountRevision.current++;
    setOrigin(value);
    setCapabilities(undefined);
    setAccount({ signedIn: false, accountId: null });
    setUploaded(new Map());
    setHistory(undefined);
    setOpenShare(undefined);
    setNotice(undefined);
  }

  function updateAccount(status: AccountStatus) {
    accountEvents.dispatchEvent(new CustomEvent(scope, { detail: status }));
  }

  useEffect(() => {
    function sync(event: Event) {
      accountRevision.current++;
      setAccount((event as CustomEvent<AccountStatus>).detail);
      setUploaded(new Map());
      setHistory(undefined);
      setOpenShare(undefined);
    }
    accountEvents.addEventListener(scope, sync);
    return () => accountEvents.removeEventListener(scope, sync);
  }, [scope]);

  useEffect(() => {
    const { accountId } = account;
    if (!accountId) return;
    let active = true;
    const revision = accountRevision.current;
    void invoke<PublicationHistory>("cloud_publication_history", {
      origin,
      accountId,
    }).then(
      (result) => {
        if (active && revision === accountRevision.current) {
          setHistory((current) => {
            if (!current) return result;
            const ids = new Set(
              current.entries.map(({ publication }) => publication.share_id),
            );
            return {
              storageUnavailable: result.storageUnavailable,
              entries: [
                ...current.entries,
                ...result.entries.filter(
                  ({ publication }) => !ids.has(publication.share_id),
                ),
              ],
            };
          });
        }
      },
      () => {
        if (active && revision === accountRevision.current)
          setNotice("historyUnavailable");
      },
    );
    return () => {
      active = false;
    };
  }, [account, origin]);

  function updateEntry(entry: PublicationEntry) {
    setHistory((current) => ({
      storageUnavailable: current?.storageUnavailable ?? false,
      entries: [
        entry,
        ...(current?.entries ?? []).filter(
          (row) => row.publication.share_id !== entry.publication.share_id,
        ),
      ],
    }));
    setOpenShare(entry.publication.share_id);
    if (!entry.saved) setNotice("historyNotSaved");
  }

  async function run(work: (isCurrent: () => boolean) => Promise<void>) {
    if (running.current) return;
    const revision = accountRevision.current;
    const isCurrent = () => revision === accountRevision.current;
    running.current = true;
    setBusy(true);
    setNotice(undefined);
    try {
      await work(isCurrent);
    } catch (error) {
      if (!isCurrent()) return;
      if (error === "signInRequired" || error === "historySignInRequired") {
        setAccount({ signedIn: false, accountId: null });
        setUploaded(new Map());
        setHistory(undefined);
        setOpenShare(undefined);
      }
      setNotice(
        typeof error === "string" &&
          Object.prototype.hasOwnProperty.call(text, error)
          ? (error as keyof typeof text)
          : "requestFailed",
      );
    } finally {
      running.current = false;
      setBusy(false);
    }
  }

  function uploadOriginal() {
    if ((comparison && !accountId) || !selectedIds.length || !supportsSelection)
      return;
    void run(async (isCurrent) => {
      for (const localId of selectedIds) {
        const key = receiptKey(localId);
        if (comparison && uploaded.has(key)) continue;
        const idempotencyKey =
          uploadKeys.current.get(key) ?? crypto.randomUUID();
        uploadKeys.current.set(key, idempotencyKey);
        const attemptId = crypto.randomUUID();
        setAttempt({
          id: attemptId,
          ready: false,
          cancelling: false,
          cancelFailed: false,
        });
        const ready = new Channel<null>(() => {
          setAttempt((current) =>
            current?.id === attemptId ? { ...current, ready: true } : current,
          );
        });
        try {
          const result = await invoke<{ id: string }>("cloud_upload", {
            origin,
            id: localId,
            accountId,
            idempotencyKey,
            attemptId,
            ready,
          });
          if (!isCurrent()) return;
          setUploaded((previous) => new Map(previous).set(key, result.id));
          if (cancelRequested.current === attemptId) {
            setNotice("uploadCancelled");
            return;
          }
        } finally {
          if (cancelRequested.current === attemptId)
            cancelRequested.current = undefined;
          setAttempt(undefined);
        }
      }
      setNotice(comparison ? "bothUploaded" : "uploaded");
    });
  }

  async function cancelUpload() {
    if (!attempt?.ready || cancelRequested.current === attempt.id) return;
    cancelRequested.current = attempt.id;
    setAttempt({ ...attempt, cancelling: true, cancelFailed: false });
    try {
      await invoke("cloud_cancel_upload", { attemptId: attempt.id });
    } catch {
      if (cancelRequested.current === attempt.id)
        cancelRequested.current = undefined;
      setAttempt((current) =>
        current?.id === attempt.id
          ? { ...current, cancelling: false, cancelFailed: true }
          : current,
      );
    }
  }

  function createLink(form: HTMLFormElement) {
    if (!canPublish || !accountId) return;
    const fields = new FormData(form);
    void run(async (isCurrent) => {
      const expiry = fields.get("expiry");
      let expiresAt: string | undefined;
      if (typeof expiry === "string" && expiry) {
        const date = new Date(expiry);
        if (!Number.isFinite(date.getTime()) || date.getTime() <= Date.now()) {
          throw "invalidShareExpiry";
        }
        expiresAt = date.toISOString().replace(/\.\d{3}Z$/, "Z");
      }
      const password = fields.get("linkPassword");
      if (typeof password === "string" && password) {
        const bytes = new TextEncoder().encode(password).length;
        if (
          bytes < 12 ||
          bytes > 72 ||
          /[\r\n]/.test(password) ||
          password.includes("\0")
        ) {
          throw "invalidSharePassword";
        }
      }
      const options = {
        origin,
        accountId,
        expiresAt,
        password: password || undefined,
      };
      const result = comparison
        ? await invoke<PublicationEntry>("cloud_share_comparison", {
            request: {
              ...options,
              leftLocalId: comparison[0].id,
              leftUploadId: uploaded.get(receiptKey(comparison[0].id)),
              rightLocalId: comparison[1].id,
              rightUploadId: uploaded.get(receiptKey(comparison[1].id)),
            },
          })
        : await invoke<PublicationEntry>("cloud_share", {
            ...options,
            localId: id,
            uploadId: id && uploaded.get(receiptKey(id)),
          });
      form.reset();
      if (isCurrent()) updateEntry(result);
    });
  }

  const panel = (
    <>
      {dismiss && (
        <button
          type="button"
          className="quiet-button"
          disabled={busy}
          onClick={dismiss.close}
        >
          {dismiss.label}
        </button>
      )}
      {comparison && (
        <div className="library-editor">
          <div>
            {text.leftSource}: {comparison[0].label}
          </div>
          <div>
            {text.rightSource}: {comparison[1].label}
          </div>
          <p>{text.comparisonConsent}</p>
          {capabilities && !supportsSelection && (
            <p role="status">{text.comparisonUnsupported}</p>
          )}
        </div>
      )}
      <form
        className="library-editor"
        onSubmit={(event) => {
          event.preventDefault();
          void run(async (isCurrent) => {
            const result = await invoke<
              AccountStatus & {
                capabilities: { shares: ShareCapabilities };
              }
            >("cloud_probe", { origin });
            if (!isCurrent()) return;
            setCapabilities(result.capabilities.shares);
            if (accountId !== result.accountId) {
              setUploaded(new Map());
              setHistory(undefined);
              setOpenShare(undefined);
            }
            setAccount({
              signedIn: result.signedIn,
              accountId: result.accountId,
            });
            localStorage.setItem("shotbeam.server", scope);
            setNotice("connected");
          });
        }}
      >
        <label>
          {text.origin}
          <input
            value={origin}
            required
            maxLength={512}
            placeholder="https://shotbeam.example"
            disabled={busy}
            onChange={(e) => changeOrigin(e.target.value)}
          />
        </label>
        <button className="quiet-button" disabled={busy}>
          {text.connect}
        </button>
      </form>
      {capabilities && !accountId && (
        <form
          className="library-editor"
          onSubmit={(event) => {
            event.preventDefault();
            const form = event.currentTarget;
            const data = new FormData(form);
            const register =
              (event.nativeEvent as SubmitEvent).submitter?.getAttribute(
                "value",
              ) === "register";
            void run(async () => {
              const session = await invoke<{ user: { id: string } }>(
                "cloud_sign_in",
                {
                  origin,
                  email: data.get("email"),
                  password: data.get("password"),
                  register,
                },
              );
              form.reset();
              updateAccount({ signedIn: true, accountId: session.user.id });
            });
          }}
        >
          <p>{text.historySignInRequired}</p>
          <label>
            {text.email}
            <input name="email" type="email" autoComplete="username" required />
          </label>
          <label>
            {text.password}
            <input
              name="password"
              type="password"
              autoComplete="current-password"
              required
            />
          </label>
          <div className="library-actions">
            <button className="quiet-button" disabled={busy}>
              {text.login}
            </button>
            <button className="quiet-button" value="register" disabled={busy}>
              {text.register}
            </button>
          </div>
        </form>
      )}
      {signedIn && (
        <div className="library-editor">
          <div className="library-actions">
            {supportsSelection && (!comparison || !allUploaded) && (
              <button
                className="quiet-button"
                disabled={
                  busy ||
                  !selectedIds.length ||
                  Boolean(comparison && !accountId)
                }
                onClick={uploadOriginal}
              >
                {comparison
                  ? selectedIds.some((localId) =>
                      uploaded.has(receiptKey(localId)),
                    )
                    ? text.uploadRemaining
                    : text.uploadBoth
                  : text.upload}
              </button>
            )}
            {attempt && (
              <button
                className="quiet-button"
                disabled={!attempt.ready || attempt.cancelling}
                onClick={() => void cancelUpload()}
              >
                {text.cancelUpload}
              </button>
            )}
            <button
              className="quiet-button"
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  try {
                    await invoke("cloud_sign_out", { origin });
                  } finally {
                    updateAccount({ signedIn: false, accountId: null });
                  }
                })
              }
            >
              {text.logout}
            </button>
          </div>
          {attempt && (
            <div role="status">
              <progress aria-label={text.uploading} />{" "}
              {attempt.cancelling ? text.cancelling : text.uploading}
              {attempt.cancelFailed && <p>{text.cancelFailed}</p>}
            </div>
          )}
          {!comparison && <p>{id ? text.private : text.select}</p>}
          {accountId && allUploaded && supportsSelection && (
            <form
              key={JSON.stringify([scope, accountId, selectedIds])}
              className="library-editor"
              onSubmit={(event) => {
                event.preventDefault();
                createLink(event.currentTarget);
              }}
            >
              {capabilities?.expiry && (
                <label>
                  {text.expires}
                  <input
                    name="expiry"
                    type="datetime-local"
                    disabled={!canPublish}
                  />
                </label>
              )}
              {capabilities?.password_protection && (
                <label>
                  {text.linkPassword}
                  <input
                    name="linkPassword"
                    type="password"
                    autoComplete="new-password"
                    maxLength={72}
                    disabled={!canPublish}
                  />
                </label>
              )}
              <button className="quiet-button" disabled={!canPublish}>
                {text.publish}
              </button>
            </form>
          )}
          {accountId && (
            <section className="library-editor" aria-label={text.history}>
              <strong>{text.history}</strong>
              <p>{text.sessionLinks}</p>
              <p>{text.localDeletion}</p>
              <button
                className="quiet-button"
                disabled={busy}
                onClick={() =>
                  void run(async (isCurrent) => {
                    const result = await invoke<PublicationHistory>(
                      "cloud_publication_history",
                      { origin, accountId },
                    );
                    if (isCurrent()) setHistory(result);
                  })
                }
              >
                {text.reloadHistory}
              </button>
              {history?.storageUnavailable && <p>{text.historyUnavailable}</p>}
              {history &&
                !history.storageUnavailable &&
                !history.entries.length && <p>{text.historyEmpty}</p>}
              {history?.entries.map(({ publication: row, link, saved }) => {
                const shareId = row.share_id;
                const revoked = row.revoked_at_ms !== null;
                return (
                  <div key={shareId}>
                    <button
                      className="quiet-button"
                      aria-expanded={openShare === shareId}
                      onClick={() =>
                        setOpenShare(
                          openShare === shareId ? undefined : shareId,
                        )
                      }
                    >
                      {row.comparison_right && `${text.comparisonTitle} · `}
                      {text.createdOn}{" "}
                      {new Date(row.created_at_ms).toLocaleString(language)}
                      {revoked && ` · ${text.revokedOn}`}
                    </button>
                    {openShare === shareId && (
                      <div className="library-editor">
                        <p>
                          {row.comparison_right
                            ? text.leftSource
                            : text.localCapture}
                          : <code>{row.local_id}</code>
                        </p>
                        {row.comparison_right && (
                          <p>
                            {text.rightSource}:{" "}
                            <code>{row.comparison_right.local_id}</code>
                          </p>
                        )}
                        {!saved && <p>{text.historyNotSaved}</p>}
                        {row.expires_at && (
                          <p>
                            {text.expiresOn}{" "}
                            {new Date(row.expires_at).toLocaleString(language)}
                          </p>
                        )}
                        {revoked ? (
                          <p>
                            {text.revokedOn}{" "}
                            {new Date(row.revoked_at_ms!).toLocaleString(
                              language,
                            )}
                          </p>
                        ) : link ? (
                          <>
                            {link.password_protected && (
                              <p>{text.passwordProtected}</p>
                            )}
                            <label>
                              {text.share}
                              <input
                                readOnly
                                value={link.url}
                                onFocus={(event) => event.target.select()}
                              />
                            </label>
                            {!link.password_protected && link.download_url && (
                              <label>
                                {text.download}
                                <input
                                  readOnly
                                  value={link.download_url}
                                  onFocus={(event) => event.target.select()}
                                />
                              </label>
                            )}
                            <button
                              className="quiet-button"
                              disabled={busy}
                              onClick={() =>
                                void run(async () => {
                                  await invoke("cloud_copy_share_link", {
                                    origin,
                                    accountId,
                                    shareId,
                                  });
                                  setNotice("copied");
                                })
                              }
                            >
                              {text.copyLink}
                            </button>
                          </>
                        ) : (
                          <p>{text.linkUnavailable}</p>
                        )}
                        {!revoked && (
                          <button
                            className="quiet-button"
                            disabled={busy}
                            onClick={() =>
                              void run(async (isCurrent) => {
                                const entry = await invoke<PublicationEntry>(
                                  "cloud_revoke",
                                  { origin, accountId, shareId },
                                );
                                if (!isCurrent()) return;
                                setNotice("revoked");
                                updateEntry(entry);
                              })
                            }
                          >
                            {text.revoke}
                          </button>
                        )}
                      </div>
                    )}
                  </div>
                );
              })}
            </section>
          )}
        </div>
      )}
      {notice && <p role="status">{text[notice]}</p>}
    </>
  );

  return dismiss ? (
    <dialog
      ref={dialog}
      className="comparison-publication"
      aria-label={comparison ? text.comparisonTitle : text.title}
      onCancel={(event) => {
        event.preventDefault();
        if (!running.current) dismiss.close();
      }}
    >
      <div className="cloud-panel">
        <strong>{comparison ? text.comparisonTitle : text.title}</strong>
        {panel}
      </div>
    </dialog>
  ) : (
    <details className="cloud-panel" open={initialOpen}>
      <summary>{text.title}</summary>
      {panel}
    </details>
  );
}
