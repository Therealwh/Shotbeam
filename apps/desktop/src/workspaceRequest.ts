export type RewindShortcut = "startReplayBuffer" | "saveLastReplay";

export function rewindShortcut(action: unknown): RewindShortcut | undefined {
  if (action === "startReplayBuffer" || action === "saveLastReplay")
    return action;
}

export function rewindFocusTarget(
  shortcut: RewindShortcut,
  state: { inSession: boolean; canConsent: boolean; canSaveClip: boolean },
): "consent" | "saveClip" | "heading" {
  if (shortcut === "startReplayBuffer" && !state.inSession && state.canConsent)
    return "consent";
  if (shortcut === "saveLastReplay" && state.canSaveClip) return "saveClip";
  return "heading";
}

type WorkspaceDestination =
  | { kind: "editCapture"; id: string }
  | { kind: "openRecentCaptures" }
  | { kind: RewindShortcut };

export type WorkspaceRequest = WorkspaceDestination | { kind: "openEditor" };

export function resolveWorkspaceRequest(
  request: WorkspaceRequest,
  {
    blocked,
    libraryLoaded,
    captureId,
  }: {
    blocked: boolean;
    libraryLoaded: boolean;
    captureId?: string;
  },
): WorkspaceDestination | undefined {
  if (blocked) return;
  if (request.kind !== "openEditor") return request;
  if (captureId) return { kind: "editCapture", id: captureId };
  if (libraryLoaded) return { kind: "openRecentCaptures" };
}
