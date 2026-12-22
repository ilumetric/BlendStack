import React, { useEffect, useRef } from "react";
import ReactDOM from "react-dom/client";
import { listen } from "@tauri-apps/api/event";
import "@fontsource-variable/inter";
import "./styles.css";
import { useStore } from "./store";
import { resolveLanguage } from "./i18n/core";
import { api } from "./lib/api";
import { useDocumentClasses } from "./lib/document";
import { useOverlay } from "./lib/overlay";
import { Toasts } from "./components/bits";
import { OpenWith, nextFile } from "./views/OpenWithSheet";

/**
 * The small window at the mouse pointer that asks which Blender opens a file
 * double-clicked in the file manager (src-tauri/src/picker.rs).
 */
function Picker() {
  const booted = useStore((s) => s.booted);
  const file = useStore((s) => s.openFiles[0]);
  const content = useRef<HTMLDivElement>(null);
  useDocumentClasses();
  useOverlay(true, nextFile);

  // The window is as tall as the question; the first report also shows it.
  const ready = booted && !!file;
  useEffect(() => {
    const el = content.current;
    if (!ready || !el) return;
    // Right away too: a hidden page may not get frames, which the observer needs.
    const fit = () => void api.pickerFit(el.offsetHeight);
    fit();
    const observer = new ResizeObserver(fit);
    observer.observe(el);
    return () => observer.disconnect();
  }, [ready]);

  useEffect(() => {
    if (booted && !file) void api.closePicker();
  }, [booted, file]);

  if (!ready) return null;
  return (
    <div className="picker">
      <div ref={content}>
        <OpenWith file={file} dragRegion="deep" />
      </div>
      <Toasts />
    </div>
  );
}

async function boot() {
  const { queueFiles, refreshInstalled } = useStore.getState();
  await listen("picker:files", async () => queueFiles(await api.takePickerFiles()));
  await listen("library:changed", () => void refreshInstalled());
  const { system, settings, installed } = await api.bootstrap();
  queueFiles(await api.takePickerFiles());
  useStore.setState({ booted: true, system, settings, lang: resolveLanguage(settings.language), installed });
}

window.addEventListener("contextmenu", (e) => e.preventDefault());
window.addEventListener("keydown", (e) => {
  // Browser accelerators make no sense here; a reload would lose the file.
  if (e.key === "F5" || ((e.ctrlKey || e.metaKey) && /^Key[RPFGUJ]$/.test(e.code))) e.preventDefault();
});

void boot();
ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <Picker />
  </React.StrictMode>,
);
