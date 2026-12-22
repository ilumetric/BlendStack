import { useEffect } from "react";
import { useStore } from "../store";
import { languageDirection } from "../i18n";

/** Keeps the page's theme, material and language in step with the settings. */
export function useDocumentClasses() {
  const system = useStore((s) => s.system);
  const theme = useStore((s) => s.settings?.theme);
  const lang = useStore((s) => s.lang);
  useEffect(() => {
    const root = document.documentElement;
    root.classList.toggle("translucent", !!system?.translucent);
    root.classList.forEach((c) => c.startsWith("os-") && root.classList.remove(c));
    if (system) root.classList.add(`os-${system.os}`);
    if (theme && theme !== "system") root.dataset.theme = theme;
    else delete root.dataset.theme;
    root.lang = lang;
    root.dir = languageDirection(lang);
  }, [system, theme, lang]);
}
