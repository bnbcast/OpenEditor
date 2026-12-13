import { useRef, type CSSProperties, type ReactNode } from "react";
import { Button, Dialog, DialogContent, DialogTitle, ScrollArea } from "@openreel/ui";
import { MobileEditorIcon } from "./MobileEditorIcon";
import "./mobile-tools.css";
import { useT } from "@openreel/i18n/react";

/**
 * Generic Radix bottom sheet for whole editor panels (e.g. Assets, Inspector).
 * `children` is rendered as-is inside the sheet's ScrollArea body, so callers
 * own any panel-specific layout/padding. Anchoring reuses `.mobile-editor-sheet`:
 * without `topOffset` the CSS default applies (200px iOS / 232px Android from
 * the top, plus the top safe-area inset); with it, the sheet top is set to
 * `topOffset` px (plus the top safe-area inset), clamped like
 * MobileCaptionSheet so at least 320px of sheet stays on screen.
 */
export function MobilePanelSheet({ open, onOpenChange, title, children, topOffset }: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Panel heading, rendered in the sheet's DialogTitle. Pass an already-translated string. */
  title: ReactNode;
  /** Panel content (e.g. AssetsPanel / InspectorPanel), rendered in the scroll body. */
  children: ReactNode;
  /** Optional px distance from the viewport top to the sheet's top edge. */
  topOffset?: number;
}) {
  const t = useT();
  const contentRef = useRef<HTMLDivElement>(null);
  const android = typeof navigator !== "undefined" && /Android/i.test(navigator.userAgent);
  const hasTopOffset = topOffset !== undefined && Number.isFinite(topOffset) && topOffset >= 0;
  const style: CSSProperties = hasTopOffset
    ? ({
        "--mobile-sheet-top": `min(calc(${topOffset}px + env(safe-area-inset-top, 0px)), calc(100dvh - 320px))`,
        paddingBottom: "env(safe-area-inset-bottom, 0px)",
      } as CSSProperties)
    : { paddingBottom: "env(safe-area-inset-bottom, 0px)" };
  const closeLabel = typeof title === "string" && title.trim() ? t("Close {title}", { title }) : t("Close");
  return <Dialog open={open} onOpenChange={onOpenChange}>
    <DialogContent ref={contentRef} hideCloseButton aria-describedby={undefined}
      className="mobile-editor-sheet mobile-panel-sheet" overlayClassName="mobile-editor-sheet-scrim"
      data-platform={android ? "android" : "ios"} style={style}
      onOpenAutoFocus={event => { event.preventDefault(); contentRef.current?.focus({ preventScroll: true }); }}>
      <div className="mobile-sheet-grabber" aria-hidden><span/></div>
      <div className="mobile-sheet-heading"><DialogTitle>{title}</DialogTitle><Button variant="ghost" className="mobile-panel-sheet-close" onClick={() => onOpenChange(false)} aria-label={closeLabel} style={{ width: 44, height: 44, minWidth: 44, minHeight: 44, padding: 0, flexShrink: 0 }}><MobileEditorIcon name="close" size={20}/></Button></div>
      <ScrollArea className="mobile-sheet-scroll"><div className="mobile-panel-sheet-content">{children}</div></ScrollArea>
    </DialogContent>
  </Dialog>;
}
