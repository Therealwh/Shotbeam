import { describe, expect, it } from "vitest";
import {
  resolveWorkspaceRequest,
  rewindFocusTarget,
  rewindShortcut,
} from "./workspaceRequest";

const ready = { blocked: false, libraryLoaded: true, captureId: "selected" };

const rewindIdle = { inSession: false, canConsent: true, canSaveClip: false };

describe("Frame Rewind shortcut focus", () => {
  it("targets the consent checkbox only when it is enabled and idle", () => {
    expect(rewindFocusTarget("startReplayBuffer", rewindIdle)).toBe("consent");
    expect(
      rewindFocusTarget("startReplayBuffer", {
        ...rewindIdle,
        canConsent: false,
      }),
    ).toBe("heading");
    expect(
      rewindFocusTarget("startReplayBuffer", {
        ...rewindIdle,
        inSession: true,
      }),
    ).toBe("heading");
  });

  it("targets the existing save control only when it is actionable", () => {
    expect(rewindFocusTarget("saveLastReplay", rewindIdle)).toBe("heading");
    expect(
      rewindFocusTarget("saveLastReplay", { ...rewindIdle, inSession: true }),
    ).toBe("heading");
    expect(
      rewindFocusTarget("saveLastReplay", {
        inSession: true,
        canConsent: false,
        canSaveClip: true,
      }),
    ).toBe("saveClip");
  });
});

describe("workspace shortcuts", () => {
  it.each([{ kind: "openEditor" }, { kind: "openRecentCaptures" }] as const)(
    "defers $kind while another workspace is open",
    (request) => {
      expect(
        resolveWorkspaceRequest(request, { ...ready, blocked: true }),
      ).toBeUndefined();
      expect(resolveWorkspaceRequest(request, ready)).toBeDefined();
    },
  );

  it.each(["startReplayBuffer", "saveLastReplay"] as const)(
    "routes %s after the current workspace closes, even with an empty library",
    (action) => {
      expect(rewindShortcut(action)).toBe(action);
      const request = { kind: action };
      expect(
        resolveWorkspaceRequest(request, {
          blocked: true,
          libraryLoaded: false,
        }),
      ).toBeUndefined();
      expect(
        resolveWorkspaceRequest(request, {
          blocked: false,
          libraryLoaded: false,
        }),
      ).toEqual(request);
    },
  );

  it("opens the current capture in the existing editor", () => {
    expect(resolveWorkspaceRequest({ kind: "openEditor" }, ready)).toEqual({
      kind: "editCapture",
      id: "selected",
    });
  });

  it("waits for startup before falling back to Recent Captures for an empty library", () => {
    const request = { kind: "openEditor" } as const;
    expect(
      resolveWorkspaceRequest(request, {
        blocked: false,
        libraryLoaded: false,
      }),
    ).toBeUndefined();
    expect(
      resolveWorkspaceRequest(request, { blocked: false, libraryLoaded: true }),
    ).toEqual({ kind: "openRecentCaptures" });
  });

  it("opens Recent Captures without opening the selected image", () => {
    expect(
      resolveWorkspaceRequest({ kind: "openRecentCaptures" }, ready),
    ).toEqual({ kind: "openRecentCaptures" });
  });
});
