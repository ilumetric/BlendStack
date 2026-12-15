import { useEffect, useRef } from "react";
import { create } from "zustand";

/**
 * Counts open overlays (sheets, menus, popovers). The Chat tab is a native
 * WebView drawn above the page, so it steps aside while any overlay is open.
 */
export const useOverlays = create<{ count: number }>(() => ({ count: 0 }));

type Layer = { current: (() => void) | undefined };

/** Open overlays, topmost last: Escape closes only that one. */
const layers: Layer[] = [];

window.addEventListener("keydown", (e) => {
  if (e.key === "Escape") layers.at(-1)?.current?.();
});

export function useOverlay(active = true, onEscape?: () => void) {
  const layer = useRef(onEscape);
  useEffect(() => {
    layer.current = onEscape;
  });
  useEffect(() => {
    if (!active) return;
    layers.push(layer);
    useOverlays.setState({ count: layers.length });
    return () => {
      layers.splice(layers.lastIndexOf(layer), 1);
      useOverlays.setState({ count: layers.length });
    };
  }, [active]);
}
