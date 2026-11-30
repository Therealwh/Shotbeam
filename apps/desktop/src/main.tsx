import React from "react";
import ReactDOM from "react-dom/client";
import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import App from "./App";
import { AppearanceProvider } from "./Appearance";
import Shelf from "./Shelf";
import { RewindIndicator } from "./RewindPanel";
import { RegionOverlay } from "./RegionOverlay";

const label = isTauri() ? getCurrentWindow().label : "";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <AppearanceProvider>
    {label.startsWith("capture-overlay-") ? (
      <RegionOverlay />
    ) : label === "quick-shelf" ? (
      <Shelf />
    ) : label.startsWith("rewind-indicator-") ? (
      <RewindIndicator />
    ) : (
      <React.StrictMode>
        <App />
      </React.StrictMode>
    )}
  </AppearanceProvider>,
);
