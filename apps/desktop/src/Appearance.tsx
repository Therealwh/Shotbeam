import {
  createContext,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useState,
  type ReactNode,
} from "react";
import type { Language } from "./i18n";
import "./appearance.css";

const storageKey = "shotbeam.appearance";
const themes = ["system", "dark", "light"] as const;
const accents = ["cyan", "violet", "amber"] as const;
const interfaceSizes = ["compact", "standard", "large"] as const;

type Theme = (typeof themes)[number];
type Accent = (typeof accents)[number];
type InterfaceSize = (typeof interfaceSizes)[number];
type Preferences = {
  theme: Theme;
  accent: Accent;
  interfaceSize: InterfaceSize;
  reduceMotion: boolean;
};

const defaults: Preferences = {
  theme: "system",
  accent: "cyan",
  interfaceSize: "standard",
  reduceMotion: false,
};

function isChoice<T extends string>(
  choices: readonly T[],
  value: unknown,
): value is T {
  return choices.some((choice) => choice === value);
}

function readPreferences(): Preferences {
  try {
    const value = window.localStorage.getItem(storageKey);
    const stored = value ? JSON.parse(value) : null;
    return {
      theme: isChoice(themes, stored?.theme) ? stored.theme : defaults.theme,
      accent: isChoice(accents, stored?.accent)
        ? stored.accent
        : defaults.accent,
      interfaceSize: isChoice(interfaceSizes, stored?.interfaceSize)
        ? stored.interfaceSize
        : defaults.interfaceSize,
      reduceMotion: stored?.reduceMotion === true,
    };
  } catch {
    return defaults;
  }
}

const AppearanceContext = createContext<{
  preferences: Preferences;
  save: (preferences: Preferences) => void;
} | null>(null);

export function AppearanceProvider({ children }: { children: ReactNode }) {
  const [preferences, setPreferences] = useState(readPreferences);
  const { theme, accent, interfaceSize, reduceMotion } = preferences;

  useLayoutEffect(() => {
    const root = document.documentElement;
    const light = window.matchMedia?.("(prefers-color-scheme: light)");
    function apply() {
      root.dataset.theme =
        theme === "system" ? (light?.matches ? "light" : "dark") : theme;
      root.dataset.accent = accent;
      root.dataset.interfaceSize = interfaceSize;
      root.toggleAttribute("data-reduce-motion", reduceMotion);
    }
    apply();
    if (theme === "system") light?.addEventListener("change", apply);
    return () => {
      if (theme === "system") light?.removeEventListener("change", apply);
      delete root.dataset.theme;
      delete root.dataset.accent;
      delete root.dataset.interfaceSize;
      root.removeAttribute("data-reduce-motion");
    };
  }, [theme, accent, interfaceSize, reduceMotion]);

  useEffect(() => {
    function sync(event: StorageEvent) {
      if (event.key === storageKey || event.key === null) {
        setPreferences(readPreferences());
      }
    }
    window.addEventListener("storage", sync);
    return () => window.removeEventListener("storage", sync);
  }, []);

  function save(next: Preferences) {
    setPreferences(next);
    try {
      window.localStorage.setItem(storageKey, JSON.stringify(next));
    } catch {
      // The current window still honors changes when storage is unavailable.
    }
  }

  return (
    <AppearanceContext.Provider value={{ preferences, save }}>
      {children}
    </AppearanceContext.Provider>
  );
}

const copy = {
  en: {
    title: "Appearance",
    theme: "Theme",
    dark: "Dark",
    light: "Light",
    system: "System",
    accent: "Accent color",
    cyan: "Cyan",
    violet: "Violet",
    amber: "Amber",
    interfaceSize: "Interface size",
    compact: "Compact",
    standard: "Standard",
    large: "Large",
    reduceMotion: "Reduce motion",
    motionHelp: "Shotbeam also follows your system’s reduced motion setting.",
  },
  ru: {
    title: "Внешний вид",
    theme: "Тема",
    dark: "Тёмная",
    light: "Светлая",
    system: "Как в системе",
    accent: "Акцентный цвет",
    cyan: "Голубой",
    violet: "Фиолетовый",
    amber: "Янтарный",
    interfaceSize: "Размер интерфейса",
    compact: "Компактный",
    standard: "Стандартный",
    large: "Крупный",
    reduceMotion: "Уменьшить движение",
    motionHelp: "Shotbeam также учитывает системную настройку анимации.",
  },
} satisfies Record<
  Language,
  Record<
    keyof Preferences | Theme | Accent | InterfaceSize | "title" | "motionHelp",
    string
  >
>;

export function Appearance({ language }: { language: Language }) {
  const context = useContext(AppearanceContext);
  const helpId = useId();
  if (!context) throw new Error("Appearance requires AppearanceProvider");
  const { preferences, save } = context;
  const text = copy[language];

  return (
    <fieldset className="appearance-settings">
      <legend>{text.title}</legend>
      <div className="appearance-settings__controls">
        <label>
          {text.theme}
          <select
            value={preferences.theme}
            onChange={(event) => {
              const theme = event.currentTarget.value;
              if (isChoice(themes, theme)) save({ ...preferences, theme });
            }}
          >
            {themes.map((theme) => (
              <option key={theme} value={theme}>
                {text[theme]}
              </option>
            ))}
          </select>
        </label>
        <label>
          {text.accent}
          <select
            value={preferences.accent}
            onChange={(event) => {
              const accent = event.currentTarget.value;
              if (isChoice(accents, accent)) save({ ...preferences, accent });
            }}
          >
            {accents.map((accent) => (
              <option key={accent} value={accent}>
                {text[accent]}
              </option>
            ))}
          </select>
        </label>
        <label>
          {text.interfaceSize}
          <select
            value={preferences.interfaceSize}
            onChange={(event) => {
              const interfaceSize = event.currentTarget.value;
              if (isChoice(interfaceSizes, interfaceSize)) {
                save({ ...preferences, interfaceSize });
              }
            }}
          >
            {interfaceSizes.map((size) => (
              <option key={size} value={size}>
                {text[size]}
              </option>
            ))}
          </select>
        </label>
        <label className="appearance-settings__motion">
          <input
            type="checkbox"
            checked={preferences.reduceMotion}
            aria-describedby={helpId}
            onChange={(event) =>
              save({
                ...preferences,
                reduceMotion: event.currentTarget.checked,
              })
            }
          />
          {text.reduceMotion}
        </label>
      </div>
      <p id={helpId}>{text.motionHelp}</p>
    </fieldset>
  );
}
