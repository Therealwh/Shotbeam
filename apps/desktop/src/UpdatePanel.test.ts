import { invoke } from "@tauri-apps/api/core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createUpdateSession } from "./UpdatePanel";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const native = vi.mocked(invoke);
const preferenceKey = "shotbeam.automaticUpdateChecks";
const release = { version: "1.3.0", notes: "Improved capture" };
const status = { enabled: true, version: "1.2.0" };

function setUp(saved?: string) {
  const storage = new Map<string, string>();
  if (saved !== undefined) storage.set(preferenceKey, saved);
  vi.stubGlobal("window", {
    localStorage: {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => storage.set(key, value),
    },
  });
  return { session: createUpdateSession(), storage };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

beforeEach(() => native.mockReset());
afterEach(() => vi.unstubAllGlobals());

describe("update checks", () => {
  it.each([undefined, "invalid"])(
    "does not contact the feed without explicit opt-in (%s)",
    async (saved) => {
      const { session } = setUp(saved);
      native.mockResolvedValueOnce(status);

      await session.start();

      expect(native.mock.calls).toEqual([["update_status"]]);
      expect(session.getSnapshot()).toMatchObject({ status, automatic: false });
    },
  );

  it("does not contact the feed on builds where the updater is disabled", async () => {
    const { session } = setUp("true");
    native.mockResolvedValueOnce({ ...status, enabled: false });

    await session.start();
    await session.check();

    expect(native.mock.calls).toEqual([["update_status"]]);
    expect(session.getSnapshot()).toMatchObject({ notice: "disabled" });
  });

  it("runs one opted-in startup check, retains its result without a subscriber, and installs only on demand", async () => {
    const { session } = setUp("true");
    const check = deferred<typeof release>();
    native.mockResolvedValueOnce(status).mockReturnValueOnce(check.promise);
    const listener = vi.fn();
    const unmount = session.subscribe(listener);
    const firstMount = session.start();
    await Promise.resolve();

    expect(session.getSnapshot().activity).toBe("checking");
    await session.check();
    await session.install(release.version);
    unmount();
    const notificationsBeforeCompletion = listener.mock.calls.length;
    check.resolve(release);
    await firstMount;
    await session.start();

    expect(listener).toHaveBeenCalledTimes(notificationsBeforeCompletion);
    expect(session.getSnapshot().release).toEqual(release);
    expect(native.mock.calls).toEqual([["update_status"], ["update_check"]]);

    native.mockResolvedValueOnce(undefined);
    await session.install(release.version);
    expect(native).toHaveBeenLastCalledWith("update_install", {
      version: "1.3.0",
    });
  });

  it("persists opt-in without duplicating an active manual check", async () => {
    const { session, storage } = setUp();
    const check = deferred<null>();
    native.mockResolvedValueOnce(status).mockReturnValueOnce(check.promise);
    await session.start();

    const manualCheck = session.check();
    session.setAutomatic(true);
    check.resolve(null);
    await manualCheck;

    expect(storage.get(preferenceKey)).toBe("true");
    expect(native.mock.calls).toEqual([["update_status"], ["update_check"]]);
    expect(session.getSnapshot()).toMatchObject({ notice: "upToDate" });

    session.setAutomatic(false);
    expect(storage.get(preferenceKey)).toBe("false");
  });

  it("reuses a completed manual check when opting in during the same session", async () => {
    const { session } = setUp();
    native.mockResolvedValueOnce(status).mockResolvedValueOnce(release);
    await session.start();
    await session.check();

    await session.setAutomatic(true);

    expect(native.mock.calls).toEqual([["update_status"], ["update_check"]]);
    expect(session.getSnapshot().release).toEqual(release);
  });

  it("checks immediately upon opt-in and permits manual retry after failure", async () => {
    const { session } = setUp();
    native
      .mockResolvedValueOnce(status)
      .mockRejectedValueOnce("checkFailed")
      .mockResolvedValueOnce(release);
    await session.start();

    await session.setAutomatic(true);
    expect(session.getSnapshot().notice).toBe("checkFailed");
    await session.setAutomatic(false);
    await session.setAutomatic(true);
    expect(native).toHaveBeenCalledTimes(2);

    await session.check();
    expect(session.getSnapshot().release).toEqual(release);
    expect(native.mock.calls).toEqual([
      ["update_status"],
      ["update_check"],
      ["update_check"],
    ]);
  });
});
