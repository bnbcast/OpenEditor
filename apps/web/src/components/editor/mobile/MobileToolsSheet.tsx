import { useEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { Button, Dialog, DialogContent, DialogTitle, Input, ScrollArea } from "@openreel/ui";
import { MobileEditorIcon } from "./MobileEditorIcon";
import { MOBILE_QUICK_TOOLS, MOBILE_TOOL_GROUPS, type MobileTool, type MobileToolId } from "./mobile-tools";
import { useT } from "@openreel/i18n/react";

const DISMISS_DISTANCE_PX = 80;
const DISMISS_VELOCITY_PX_PER_MS = 0.5;

type SheetDrag = { pointerId: number; startY: number; lastY: number; samples: { y: number; time: number }[] };

export function MobileToolsSheet({ open, onOpenChange, onTool, unavailable = [], recent = [] }: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onTool: (id: MobileToolId) => void;
  unavailable?: readonly MobileToolId[];
  recent?: readonly MobileToolId[];
}) {
  const t = useT();
  const [query, setQuery] = useState("");
  const contentRef = useRef<HTMLDivElement>(null);
  const groups = useMemo(() => {
    const terms = query.toLowerCase().trim().split(/\s+/).filter(Boolean);
    return MOBILE_TOOL_GROUPS.map(group => ({...group, items: group.items.filter(tool => {
      const text = `${tool.label} ${tool.keywords ?? ""} ${group.title}`.toLowerCase();
      return terms.every(term => text.includes(term));
    })})).filter(group => group.items.length);
  }, [query]);
  const shortcuts = recent.length
    ? recent.map(id => MOBILE_TOOL_GROUPS.flatMap(group => group.items).find(tool => tool.id === id)).filter((tool): tool is MobileTool => !!tool).slice(0, 4)
    : MOBILE_QUICK_TOOLS;
  const choose = (id: MobileToolId) => { onOpenChange(false); onTool(id); };
  const dragRef = useRef<SheetDrag | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);
  const onOpenChangeRef = useRef(onOpenChange);
  useEffect(() => { onOpenChangeRef.current = onOpenChange; }, [onOpenChange]);
  useEffect(() => { if (!open) dragCleanupRef.current?.(); }, [open]);
  useEffect(() => () => { dragCleanupRef.current?.(); }, []);
  // Drag-to-dismiss only ever starts on the grabber/heading (see JSX below), never on the
  // scrollable tool list, so it cannot fight content scrolling. touch-action: none on those
  // rows keeps the browser from claiming the gesture as a scroll.
  const handleSheetDragStart = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!event.isPrimary || dragRef.current) return;
    if (event.pointerType === "mouse" && event.button !== 0) return;
    // The heading row hosts the Done/Close button; let taps/clicks on it (and any other
    // interactive child) behave normally instead of being hijacked into a drag.
    if ((event.target as Element).closest("button, a, input, select, textarea")) return;
    const sheet = contentRef.current;
    if (!sheet) return;
    const sheetEl: HTMLDivElement = sheet;
    const pointerId = event.pointerId;
    const origin = event.currentTarget;
    try { origin.setPointerCapture(pointerId); } catch { /* pointer already gone; window listeners still track it */ }
    event.preventDefault();
    const drag: SheetDrag = { pointerId, startY: event.clientY, lastY: event.clientY, samples: [{ y: event.clientY, time: event.timeStamp }] };
    dragRef.current = drag;
    let finished = false;
    function onMove(moveEvent: PointerEvent) {
      if (moveEvent.pointerId !== pointerId || !dragRef.current) return;
      drag.lastY = moveEvent.clientY;
      drag.samples.push({ y: moveEvent.clientY, time: moveEvent.timeStamp });
      const offset = Math.max(0, moveEvent.clientY - drag.startY);
      sheetEl.style.transform = offset ? `translateY(${offset}px)` : "";
    }
    function finish(canDismiss: boolean, endY?: number, endTime?: number) {
      if (finished) return;
      finished = true;
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      dragCleanupRef.current = null;
      dragRef.current = null;
      try { if (origin.hasPointerCapture(pointerId)) origin.releasePointerCapture(pointerId); } catch { /* already released */ }
      sheetEl.style.transform = "";
      if (!canDismiss) return;
      const dy = (endY ?? drag.lastY) - drag.startY;
      const samples = [...drag.samples];
      if (endY !== undefined && endTime !== undefined) samples.push({ y: endY, time: endTime });
      const lastTime = samples[samples.length - 1]?.time ?? 0;
      const recent = samples.filter(sample => sample.time >= lastTime - 100);
      const from = recent[0];
      const to = recent[recent.length - 1];
      const velocity = from && to && to.time > from.time ? (to.y - from.y) / (to.time - from.time) : 0;
      if (dy > DISMISS_DISTANCE_PX || velocity > DISMISS_VELOCITY_PX_PER_MS) onOpenChangeRef.current(false);
    }
    function onUp(upEvent: PointerEvent) { if (upEvent.pointerId === pointerId) finish(true, upEvent.clientY, upEvent.timeStamp); }
    function onCancel(cancelEvent: PointerEvent) { if (cancelEvent.pointerId === pointerId) finish(false); }
    dragCleanupRef.current = () => finish(false);
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
  };
  return <Dialog open={open} onOpenChange={onOpenChange}>
    <DialogContent ref={contentRef} hideCloseButton aria-describedby={undefined} className="mobile-editor-sheet mobile-tools-sheet" overlayClassName="mobile-editor-sheet-scrim"
      // DialogContent's centered-dialog utility ([translate:-50%_-50%]) must not
      // apply here: the sheet is anchored by inset in mobile-tools.css, and the
      // -50% shift pushed the left half of the sheet (heading/Close and grid
      // columns 1-2: Music, Sound FX, Media, Text, Graphics, AI Generate,
      // Advanced controls) off-screen where tiles could not be tapped at all.
      // Inline style wins over the utility regardless of cascade layer/order.
      style={{ translate: "none" }}
      data-platform={/Android/i.test(navigator.userAgent) ? "android" : "ios"} onOpenAutoFocus={event => { event.preventDefault(); contentRef.current?.focus({ preventScroll: true }); }}>
      <div className="mobile-sheet-grabber" aria-hidden onPointerDown={handleSheetDragStart} style={{ touchAction: "none" }}><span/></div>
      <div className="mobile-sheet-heading" onPointerDown={handleSheetDragStart} style={{ touchAction: "none" }}><DialogTitle>{t("All tools")}</DialogTitle><Button variant="ghost" onClick={() => onOpenChange(false)} aria-label={t("Close all tools")}>{/Android/i.test(navigator.userAgent) ? <MobileEditorIcon name="close" size={20}/> : t("Done")}</Button></div>
      <ScrollArea className="mobile-sheet-scroll">
        <div className="mobile-tools-content">
          <label className="mobile-tools-search"><MobileEditorIcon name="search" size={18}/><Input aria-label={t("Search tools")} placeholder={t("Search tools, e.g. “remove background”")} value={query} onChange={event => setQuery(event.currentTarget.value)}/></label>
          {!query.trim() && <div className="mobile-recent-tools"><span>{recent.length ? t("Recent") : t("Quick access")}</span>{shortcuts.map(tool => <Button variant="ghost" key={tool.id} disabled={unavailable.includes(tool.id)} onClick={() => choose(tool.id)}>{t(tool.label)}</Button>)}</div>}
          {groups.map(group => <section key={group.title} aria-label={t(group.title)} className="mobile-tool-group"><h3>{t(group.title)}</h3><div className="mobile-tool-grid">{group.items.map(tool => <Button
            key={tool.id} variant="ghost" className={`mobile-tool-tile ${tool.ai ? "is-ai" : ""} ${tool.danger ? "is-danger" : ""}`}
            disabled={unavailable.includes(tool.id)} onClick={() => choose(tool.id)}
          ><span className="mobile-tool-tile-icon"><MobileEditorIcon name={tool.icon}/></span><span>{t(tool.label)}</span></Button>)}</div></section>)}
          {!groups.length && <p className="mobile-tools-empty" role="status">{t("No tools found. Try another name, such as captions, shaders or audio.")}</p>}
        </div>
      </ScrollArea>
    </DialogContent>
  </Dialog>;
}
