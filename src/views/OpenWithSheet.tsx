import { useEffect, useMemo, useRef, useState } from "react";
import { FileBox, Play } from "lucide-react";
import { useStore } from "../store";
import { useT } from "../i18n";
import type { InstalledBuild } from "../lib/types";
import { api } from "../lib/api";
import { bestForSeries, closestNewer, resolveDefault, series, sortInstalled } from "../lib/builds";
import { buildName, cycleLabel } from "../lib/naming";
import { Backdrop } from "../components/Dialogs";
import { Glyph } from "../components/bits";

/** The file is dealt with: on to the next one waiting. */
export const nextFile = () => useStore.setState((s) => ({ openFiles: s.openFiles.slice(1) }));

/** Picks a build for files dropped on the window or opened via "Open File…". */
export function OpenWithSheet() {
  const file = useStore((s) => s.openFiles[0]);
  return file ? (
    <Backdrop onClose={nextFile}>
      <OpenWith file={file} />
    </Backdrop>
  ) : null;
}

/** The question itself; files double-clicked in the system get it in a window of its own (picker.tsx). */
export function OpenWith({ file, dragRegion }: { file: string; dragRegion?: "deep" }) {
  const tr = useT();
  const installed = useStore((s) => s.installed);
  const settings = useStore((s) => s.settings);
  const lists = useStore((s) => s.files);
  const launch = useStore((s) => s.launch);

  const builds = useMemo(() => sortInstalled(installed), [installed]);
  // Read from the file itself; the Library lists know it for their files already.
  const [savedWith, setSavedWith] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    setSavedWith(null);
    api.fileSeries(file).then(
      (s) => current && setSavedWith(s),
      () => {},
    );
    return () => {
      current = false;
    };
  }, [file]);
  const fileSeries =
    savedWith ??
    [...(lists.recent ?? []), ...(lists.recovery ?? []), ...(lists.backups ?? [])].find((r) => r.path === file)?.series ??
    "";
  const seriesInstalled = !!fileSeries && installed.some((b) => series(b.version) === fileSeries);
  const fallback = resolveDefault(installed, settings);
  // A file from a version that isn't installed opens best in the closest newer one.
  const suggested = seriesInstalled
    ? bestForSeries(installed, fileSeries, fallback, settings?.defaultBuild ?? null)
    : ((fileSeries && closestNewer(installed, fileSeries)) || fallback);
  const [selected, setSelected] = useState<string | null>(null);

  useEffect(() => setSelected(suggested?.id ?? null), [file, suggested?.id]);

  // Enter opens the file; the button can take the focus only once a build is selected.
  const openButton = useRef<HTMLButtonElement>(null);
  const ready = !!selected;
  useEffect(() => {
    if (ready) openButton.current?.focus();
  }, [file, ready]);

  const name = file.split(/[\\/]/).pop() ?? file;
  // Stays open when Blender did not start, next to the error.
  const open = async (b: InstalledBuild | undefined) => {
    if (b && (await launch(b, file))) nextFile();
  };

  return (
    <div className="sheet small" role="dialog">
      <div className="sheet-head" data-tauri-drag-region={dragRegion} style={{ alignItems: "flex-start" }}>
        <FileBox size={30} strokeWidth={1.5} style={{ color: "var(--accent)", flex: "none" }} />
        <div style={{ flex: 1, minWidth: 0 }}>
          <h2 style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
            {tr("openWith.title", { name })}
          </h2>
          <div className="muted" style={{ fontSize: 12 }}>
            {fileSeries
              ? tr(seriesInstalled ? "openWith.saved" : "openWith.missing", { series: fileSeries })
              : tr("openWith.subtitle")}
          </div>
        </div>
      </div>
      <div className="sheet-body" style={{ maxHeight: 340, paddingLeft: 12, paddingRight: 12 }}>
        {builds.map((b) => (
          <div
            key={b.id}
            className={`row${b.id === selected ? " selected" : ""}`}
            onClick={() => setSelected(b.id)}
            onDoubleClick={() => {
              setSelected(b.id);
              void open(b);
            }}
          >
            <Glyph build={b} size="sm" />
            <div className="row-main">
              <div className="row-title">
                <span className="name">{buildName(b, tr, settings?.labels)}</span>
              </div>
              <div className="row-sub">
                {b.channel === "stable" ? tr("channel.stable") : `${cycleLabel(b.releaseCycle, tr)} · ${b.version}`}
              </div>
            </div>
          </div>
        ))}
      </div>
      <div className="sheet-foot">
        <button className="btn" onClick={nextFile}>
          {tr("common.cancel")}
        </button>
        <button
          className="btn primary"
          ref={openButton}
          disabled={!ready}
          onClick={() => void open(installed.find((b) => b.id === selected))}
        >
          <Play size={12} fill="currentColor" />
          {tr("common.open")}
        </button>
      </div>
    </div>
  );
}
