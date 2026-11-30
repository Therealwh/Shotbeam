import { expect, it } from "vitest";
import { pngPreview } from "./preview";

it("preserves PNG bytes received through both Tauri IPC transports", async () => {
  const bytes = [137, 80, 78, 71, 13, 10, 26, 10];
  for (const payload of [Uint8Array.from(bytes).buffer, bytes]) {
    const preview = pngPreview(payload);
    expect(preview.type).toBe("image/png");
    expect([...new Uint8Array(await preview.arrayBuffer())]).toEqual(bytes);
  }
});
