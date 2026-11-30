import { describe, expect, it } from "vitest";
import { compareCaptureGames } from "./Library";
import type { Capture } from "./useDesktop";

function capture(id: string, gameName?: string | null): Capture {
  return {
    id,
    gameName,
    createdAtMs: 0,
    width: 1,
    height: 1,
    byteLen: 100,
    name: null,
    favorite: false,
    tags: [],
  };
}

describe("library game order", () => {
  it("sorts game names in the selected language and keeps unlabelled screenshots last", () => {
    const collator = new Intl.Collator("ru");
    const captures = [
      capture("untagged-new", null),
      capture("yantar", "Янтарь"),
      capture("atlas-new", "Атлас"),
      capture("atlas-old", "Атлас"),
      capture("untagged-old"),
    ];

    captures.sort((a, b) => compareCaptureGames(a, b, collator));

    expect(captures.map(({ id }) => id)).toEqual([
      "atlas-new",
      "atlas-old",
      "yantar",
      "untagged-new",
      "untagged-old",
    ]);
  });
});
