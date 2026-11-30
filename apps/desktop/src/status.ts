export interface DesktopStatus {
  platform: string;
  systemCaptureAvailable: boolean;
  captureEnabled: boolean;
}

export type StatusRequest =
  | { kind: "loading" | "browser" | "error" }
  | { kind: "desktop"; status: DesktopStatus };

export function getCaptureState(request: StatusRequest) {
  switch (request.kind) {
    case "loading":
      return "checking";
    case "browser":
      return "desktopOnly";
    case "error":
      return "statusError";
    case "desktop":
      if (!request.status.systemCaptureAvailable) return "unavailable";
      return request.status.captureEnabled ? "ready" : "systemReady";
  }
}
