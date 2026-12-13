import { useEffect, useRef, type CSSProperties, type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent } from "react";
import { Button } from "@openreel/ui";
import { Lock, LockOpen, Move } from "lucide-react";
import type { HandlePosition } from "./types";
import { useT } from "@openreel/i18n/react";
import { listenTimelineGesture, useTimelineTouchGesture } from "../timeline/touch-gestures";

// Resize buttons are 44x44 hit boxes; the visible mark inside each keeps its
// original size/position (buttons centre their contents), so visuals are unchanged.
const handles: { position: HandlePosition; label: string; className: string }[] = [
  { position: "nw", label: "top left", className: "left-0 top-0 h-11 w-11 min-h-[44px] min-w-[44px] cursor-nw-resize" },
  { position: "ne", label: "top right", className: "left-full top-0 h-11 w-11 min-h-[44px] min-w-[44px] cursor-ne-resize" },
  { position: "sw", label: "bottom left", className: "left-0 top-full h-11 w-11 min-h-[44px] min-w-[44px] cursor-sw-resize" },
  { position: "se", label: "bottom right", className: "left-full top-full h-11 w-11 min-h-[44px] min-w-[44px] cursor-se-resize" },
  { position: "n", label: "top", className: "left-1/2 top-0 h-11 w-11 min-h-[44px] min-w-[44px] cursor-n-resize" },
  { position: "s", label: "bottom", className: "left-1/2 top-full h-11 w-11 min-h-[44px] min-w-[44px] cursor-s-resize" },
  { position: "w", label: "left", className: "top-1/2 left-0 h-11 w-11 min-h-[44px] min-w-[44px] cursor-w-resize" },
  { position: "e", label: "right", className: "top-1/2 left-full h-11 w-11 min-h-[44px] min-w-[44px] cursor-e-resize" },
];

export function PreviewTransformControls({ kind, aspectLocked, onToggleAspect, onMove, onResize, onFocusCanvas, moveStyle, showBorder = true }: {
  kind: "clip" | "text" | "graphic";
  aspectLocked: boolean;
  onToggleAspect: () => void;
  onMove: (event: ReactMouseEvent) => void;
  onResize: (event: ReactMouseEvent, handle: HandlePosition) => void;
  onFocusCanvas: () => void;
  moveStyle?: CSSProperties;
  showBorder?: boolean;
}) {
  const t = useT();
  const touchGesture = useTimelineTouchGesture();
  const bridgeStopRef = useRef<(() => void) | null>(null);
  const bridgeTargetRef = useRef<HTMLElement | null>(null);
  useEffect(() => () => {
    bridgeStopRef.current?.();
    bridgeStopRef.current = null;
    bridgeTargetRef.current = null;
  }, []);
  // The parent (Preview.tsx, not owned here) still applies transforms from
  // React mousemove/mouseup. For touch/pen pointers, bridge the captured
  // pointermove/up back as bubbling mouse events on the handle so that
  // parent logic completes; the mouse path below is left exactly as before.
  const dispatchToParent = (type: "mousemove" | "mouseup", event: MouseEvent) => {
    const target = bridgeTargetRef.current;
    if (!target) return;
    target.dispatchEvent(new MouseEvent(type, {
      bubbles: true,
      cancelable: true,
      clientX: event.clientX,
      clientY: event.clientY,
      screenX: event.screenX,
      screenY: event.screenY,
      altKey: event.altKey,
      ctrlKey: event.ctrlKey,
      metaKey: event.metaKey,
      shiftKey: event.shiftKey,
      button: event.button,
      buttons: event.buttons,
    }));
  };
  const startPointerDrag = (event: ReactPointerEvent, callback: (mouseEvent: ReactMouseEvent) => void) => {
    touchGesture.start(event, (mouseEvent) => {
      bridgeTargetRef.current = event.currentTarget as HTMLElement;
      bridgeStopRef.current?.();
      const endBridge = (up: MouseEvent) => {
        if ("pointerType" in up && (up as PointerEvent).pointerType !== "mouse") dispatchToParent("mouseup", up);
        // Actually unsubscribe the window listeners (previously only the
        // ref was cleared, leaking one listener set per touch drag).
        // NOTE: pointercancel also ends here and therefore commits via the
        // synthetic mouseup — parity with the parent's mouseup path; a true
        // rollback needs a parent onCancel (tracked separately).
        const stop = bridgeStopRef.current;
        bridgeStopRef.current = null;
        bridgeTargetRef.current = null;
        stop?.();
      };
      bridgeStopRef.current = listenTimelineGesture(
        touchGesture.pointerId,
        (move) => {
          if ("pointerType" in move && (move as PointerEvent).pointerType !== "mouse") dispatchToParent("mousemove", move);
        },
        endBridge,
        endBridge,
      );
      callback(mouseEvent);
    });
  };
  const AspectIcon = aspectLocked ? Lock : LockOpen;
  return <>
    {showBorder && <div className="workspace-transform-border absolute inset-0 pointer-events-none" />}
    <Button variant="ghost" size="icon"
      aria-label={t("Move selected {kind}", { kind })}
      title={t("Drag to move {kind}", { kind })}
      className="workspace-transform-move absolute left-1/2 top-1/2 -translate-x-1/2 -translate-y-1/2 h-8 w-8 rounded-full p-0 cursor-move pointer-events-auto touch-none before:absolute before:left-1/2 before:top-1/2 before:h-11 before:w-11 before:min-h-[44px] before:min-w-[44px] before:-translate-x-1/2 before:-translate-y-1/2 before:rounded-full before:content-['']"
      style={moveStyle}
      onPointerDown={(event) => startPointerDrag(event, onMove)}
      onMouseDown={(event) => { if (!touchGesture.shouldIgnoreMouse(event)) onMove(event); }}
      onClick={onFocusCanvas}
    ><Move aria-hidden="true" /></Button>
    <Button variant="ghost" size="sm"
      aria-label={aspectLocked ? t("Unlock aspect ratio") : t("Lock aspect ratio")}
      aria-pressed={aspectLocked}
      title={aspectLocked ? t("Aspect ratio locked") : t("Aspect ratio free")}
      className="workspace-transform-aspect absolute -top-8 left-1/2 -translate-x-1/2 pointer-events-auto"
      onClick={onToggleAspect}
    ><AspectIcon aria-hidden="true" /></Button>
    {handles.map(handle => <Button key={handle.position} variant="ghost" size="icon"
      // Pointer-only resize targets stay out of the tab sequence. The Move
      // control returns keyboard users to the canvas; inspector size fields
      // retain precise keyboard resizing without eight extra tab stops.
      tabIndex={-1}
      aria-label={t("Resize {kind} from {label}", { kind, label: handle.label })}
      title={t("Drag to resize from {label}", { label: handle.label })}
      data-resize-handle={handle.position}
      className={`workspace-transform-resize absolute -translate-x-1/2 -translate-y-1/2 p-0 pointer-events-auto touch-none ${handle.className}`}
      onPointerDown={event => startPointerDrag(event, mouseEvent => onResize(mouseEvent, handle.position))}
      onMouseDown={event => { if (!touchGesture.shouldIgnoreMouse(event)) onResize(event, handle.position); }}
    ><span aria-hidden="true" className={`workspace-transform-resize-mark pointer-events-none ${handle.position === "n" || handle.position === "s" ? "h-4 w-6" : handle.position === "e" || handle.position === "w" ? "h-6 w-4" : "h-4 w-4"}`} /></Button>)}
  </>;
}
