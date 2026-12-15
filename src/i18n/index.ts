import { useStore } from "../store";
import { translate, translator, type MessageKey, type Translate } from "./core";

export { LANGUAGES, languageDirection, resolveLanguage, translate } from "./core";
export type { MessageKey, Translate } from "./core";

export function useT(): Translate {
  return translator(useStore((s) => s.lang));
}

/** For use outside React components (toasts, callbacks). */
export function t(key: MessageKey, vars?: Record<string, string | number>): string {
  return translate(useStore.getState().lang, key, vars);
}
