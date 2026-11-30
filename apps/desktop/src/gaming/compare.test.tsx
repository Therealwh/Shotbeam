import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { GameCompare } from "./index";
import { planComparison } from "./comparison";

const left = { width: 400, height: 200 };
const right = { width: 200, height: 300 };

function plan(mode: "side-by-side" | "overlay" | "slider", amount = 50) {
  return planComparison(left, right, mode, amount);
}

describe("comparison composition", () => {
  it("centers native-sized images in equally sized side-by-side panes", () => {
    expect(plan("side-by-side")).toEqual({
      width: 800,
      height: 300,
      left: { x: 0, y: 50, ...left },
      right: { x: 500, y: 0, ...right },
      rightOpacity: 1,
      divider: null,
    });
  });

  it("registers overlay images to the same center and sets the second image opacity", () => {
    expect(plan("overlay", 25)).toEqual({
      width: 400,
      height: 300,
      left: { x: 0, y: 50, ...left },
      right: { x: 100, y: 0, ...right },
      rightOpacity: 0.25,
      divider: null,
    });
  });

  it.each([
    [-10, 0],
    [0, 0],
    [37, 148],
    [100, 400],
    [120, 400],
  ])("maps wipe position %s to x coordinate %s", (amount, expected) => {
    expect(plan("slider", amount)).toMatchObject({
      width: 400,
      height: 300,
      rightOpacity: 1,
      divider: expected,
    });
  });

  it("rounds the wipe to a native pixel boundary", () => {
    expect(
      planComparison({ width: 3, height: 1 }, right, "slider", 37.3).divider,
    ).toBe(75);
  });
});

describe("GameCompare controls", () => {
  it("offers independent local file pickers and all three comparison modes", () => {
    const html = renderToStaticMarkup(<GameCompare />);
    expect(html.match(/type="file"/g)).toHaveLength(2);
    for (const label of [
      "Left screenshot",
      "Right screenshot",
      "Side by side",
      "Overlay",
      "Slider",
    ]) {
      expect(html).toContain(label);
    }
    expect(html).not.toContain("Export PNG");
  });

  it("keeps a picker for the slot the host does not supply", () => {
    const html = renderToStaticMarkup(
      <GameCompare
        left={{ url: "blob:screenshot", label: "Capture A" }}
        onExport={() => {}}
      />,
    );
    expect(html.match(/type="file"/g)).toHaveLength(1);
    expect(html).toContain("Capture A");
    expect(html).toContain("Export PNG");
  });

  it("shows interactive sharing as a separate action from flattened PNG publication", () => {
    const html = renderToStaticMarkup(
      <GameCompare
        interactiveShare={{
          label: "Share interactive comparison",
          open: () => {},
        }}
        publication={{
          label: "Publish flattened PNG",
          pendingLabel: "Saving to library…",
          errorMessage: "Could not prepare publication.",
          open: async () => {},
        }}
      />,
    );
    expect(html).toContain('disabled="">Share interactive comparison</button>');
    expect(html).toContain('disabled="">Publish flattened PNG</button>');
  });

  it("disables preparation until both sources are ready", () => {
    const html = renderToStaticMarkup(
      <GameCompare
        publication={{
          label: "Prepare publication",
          pendingLabel: "Saving to library…",
          errorMessage: "Could not prepare publication.",
          open: async () => {},
        }}
      />,
    );
    expect(html).toContain('disabled="">Prepare publication</button>');
  });
});
