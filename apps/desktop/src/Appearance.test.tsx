import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Appearance, AppearanceProvider } from "./Appearance";

function renderAppearance(language: "en" | "ru" = "en") {
  return renderToStaticMarkup(
    <AppearanceProvider>
      <Appearance language={language} />
    </AppearanceProvider>,
  );
}

afterEach(() => vi.unstubAllGlobals());

describe("appearance preferences", () => {
  it("defaults to System, Cyan, Standard and reduced motion off", () => {
    const html = renderAppearance();
    expect(html).toContain('<option value="system" selected="">System');
    expect(html).toContain('<option value="light">Light');
    expect(html).toContain('<option value="dark">Dark');
    expect(html).toContain("Accent color");
    expect(html).toContain('<option value="cyan" selected="">Cyan');
    expect(html).toContain("Interface size");
    expect(html).toContain('<option value="standard" selected="">Standard');
    expect(html).toContain("Reduce motion");
    expect(html).not.toContain('checked=""');
  });

  it("restores saved choices and localizes the controls", () => {
    const getItem = vi.fn(
      () =>
        '{"theme":"light","accent":"violet","interfaceSize":"large","reduceMotion":true}',
    );
    vi.stubGlobal("window", { localStorage: { getItem } });

    const html = renderAppearance("ru");
    expect(getItem).toHaveBeenCalledWith("shotbeam.appearance");
    expect(html).toContain("Внешний вид");
    expect(html).toContain('<option value="light" selected="">Светлая');
    expect(html).toContain("Акцентный цвет");
    expect(html).toContain('<option value="violet" selected="">Фиолетовый');
    expect(html).toContain("Размер интерфейса");
    expect(html).toContain('<option value="large" selected="">Крупный');
    expect(html).toContain('checked=""');
  });

  it.each([
    '{"theme":"light","reduceMotion":true}',
    '{"theme":"light","accent":"#000000","interfaceSize":2,"reduceMotion":true}',
  ])("defaults missing or invalid new preferences in %s", (stored) => {
    vi.stubGlobal("window", { localStorage: { getItem: () => stored } });

    const html = renderAppearance();
    expect(html).toContain('<option value="light" selected="">Light');
    expect(html).toContain('<option value="cyan" selected="">Cyan');
    expect(html).toContain('<option value="standard" selected="">Standard');
    expect(html).toContain('checked=""');
  });

  it.each(["{", '{"theme":"unknown","reduceMotion":"true"}'])(
    "recovers from invalid saved settings %s",
    (stored) => {
      vi.stubGlobal("window", { localStorage: { getItem: () => stored } });
      const html = renderAppearance();
      expect(html).toContain('<option value="system" selected="">System');
      expect(html).toContain('<option value="cyan" selected="">Cyan');
      expect(html).toContain('<option value="standard" selected="">Standard');
      expect(html).not.toContain('checked=""');
    },
  );
});
