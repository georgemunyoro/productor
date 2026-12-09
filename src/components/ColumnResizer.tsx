import { useUi } from "../ui";

/** Narrower than this and tables and code stop being readable. */
const MIN = 480;
/** Dragged to within this of the edge, the column fills the window, and
 * keeps filling it as the window grows. */
const SNAP = 32;

/**
 * Handles on both edges of the centred content column. Dragging either
 * widens or narrows it symmetrically; double-clicking goes back to the
 * default width. The width is the same in every view and is remembered.
 */
export function ColumnResizer() {
  const { setColumnWidth } = useUi.getState();

  const start = (e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    const handle = e.currentTarget;
    const area = handle.parentElement!.getBoundingClientRect();
    const centre = area.left + area.width / 2;
    handle.setPointerCapture(e.pointerId);
    document.body.classList.add("resizing-column");
    const move = (ev: PointerEvent) => {
      const width = Math.round(2 * Math.abs(ev.clientX - centre));
      setColumnWidth(width >= area.width - SNAP ? "full" : Math.max(MIN, width));
    };
    const stop = () => {
      document.body.classList.remove("resizing-column");
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", stop);
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", stop);
  };

  const handle = (side: "left" | "right") => (
    <div
      className={`column-resizer ${side}`}
      role="separator"
      aria-orientation="vertical"
      aria-label="Content width"
      title="Drag to change the content width; double-click to reset"
      onPointerDown={start}
      onDoubleClick={() => setColumnWidth(null)}
    />
  );
  return (
    <>
      {handle("left")}
      {handle("right")}
    </>
  );
}
