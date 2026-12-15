import { useLayoutEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useOverlays } from "../lib/overlay";

/**
 * Blender Chat in a native WebView placed edge to edge over `.chat-host`
 * (see chat.rs), so the site reads as part of the window.
 */
export function ChatView() {
  const host = useRef<HTMLDivElement>(null);
  const overlays = useOverlays((s) => s.count);

  useLayoutEffect(() => {
    const el = host.current;
    if (!el) return;
    if (overlays > 0) {
      void invoke("chat_hide");
      return;
    }
    let frame = 0;
    let last = "";
    const place = () => {
      const { left: x, top: y, width, height } = el.getBoundingClientRect();
      const rect = `${x} ${y} ${width} ${height}`;
      if (rect === last) return;
      last = rect;
      void invoke("chat_show", { x, y, width, height });
    };
    // While the window is resized: at most one call per frame.
    const schedule = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(place);
    };
    place();
    const ro = new ResizeObserver(schedule);
    ro.observe(el);
    window.addEventListener("resize", schedule);
    return () => {
      cancelAnimationFrame(frame);
      ro.disconnect();
      window.removeEventListener("resize", schedule);
    };
  }, [overlays]);

  useLayoutEffect(() => () => void invoke("chat_hide"), []);

  return <div ref={host} className="view chat-host" />;
}
