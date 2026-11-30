import { describe, expect, it } from "vitest";
import { getCaptureState } from "./status";

describe("capture availability", () => {
  it("distinguishes checking, browser preview, and a failed native request", () => {
    expect(getCaptureState({ kind: "loading" })).toBe("checking");
    expect(getCaptureState({ kind: "browser" })).toBe("desktopOnly");
    expect(getCaptureState({ kind: "error" })).toBe("statusError");
  });

  it("does not treat an available system API as an enabled capture adapter", () => {
    expect(
      getCaptureState({
        kind: "desktop",
        status: {
          platform: "windows",
          systemCaptureAvailable: true,
          captureEnabled: false,
        },
      }),
    ).toBe("systemReady");
  });

  it("reports unavailable capture when the system rejects it", () => {
    expect(
      getCaptureState({
        kind: "desktop",
        status: {
          platform: "windows",
          systemCaptureAvailable: false,
          captureEnabled: false,
        },
      }),
    ).toBe("unavailable");
  });
});
