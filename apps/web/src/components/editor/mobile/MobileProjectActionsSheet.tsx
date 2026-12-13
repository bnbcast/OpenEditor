import { useRef, useState } from "react";
import { Button, Dialog, DialogContent, DialogTitle, Input, ScrollArea } from "@openreel/ui";
import { Copy, FolderOpen, Pencil, Share2, Trash2 } from "lucide-react";
import { useT } from "@openreel/i18n/react";
import { MobileEditorIcon } from "./MobileEditorIcon";
import "./mobile-tools.css";

/**
 * Bottom sheet of actions for one saved draft. Mount it only while a draft
 * is selected; unmounting (via `onClose`) closes it. Optional callbacks are
 * hidden when omitted, so the caller only offers actions backed by a real
 * API. A callback signals failure by rejecting, resolving `false`, or
 * resolving `{ success: false }` (e.g. a store `ActionResult`); the sheet
 * then stays open and shows an error. On success it calls `onClose`.
 */
export interface MobileProjectDraftRef {
  id: string;
  name: string;
  /**
   * MobileProjectHome cards are keyed by `AutoSaveMetadata.projectId`, but
   * `recoverFromAutoSave` needs the save-slot `id` and
   * `autoSaveManager.clearProjectSaves` needs `projectId`. Pass either or
   * both when known so wiring does not have to guess what `id` carries.
   */
  projectId?: string;
  saveId?: string;
}

export interface MobileProjectActionsSheetProps {
  draft: MobileProjectDraftRef;
  onClose: () => void;
  onOpen: (draft: MobileProjectDraftRef) => void | Promise<unknown>;
  onRename?: (draft: MobileProjectDraftRef, name: string) => void | Promise<unknown>;
  onDuplicate?: (draft: MobileProjectDraftRef) => void | Promise<unknown>;
  onDelete?: (draft: MobileProjectDraftRef) => void | Promise<unknown>;
  onShare?: (draft: MobileProjectDraftRef) => void | Promise<unknown>;
}

type SheetMode = "actions" | "rename" | "confirm-delete";
type BusyAction = "open" | "rename" | "duplicate" | "delete" | "share" | null;

const rowClassName =
  "flex h-auto min-h-12 w-full min-w-0 items-center justify-start gap-3 whitespace-normal px-3 text-left";

function isFailureResult(result: unknown): boolean {
  return (
    result === false ||
    (typeof result === "object" &&
      result !== null &&
      "success" in result &&
      (result as { success: unknown }).success === false)
  );
}

export function MobileProjectActionsSheet({
  draft,
  onClose,
  onOpen,
  onRename,
  onDuplicate,
  onDelete,
  onShare,
}: MobileProjectActionsSheetProps) {
  const t = useT();
  const contentRef = useRef<HTMLDivElement>(null);
  const busyRef = useRef(false);
  const [mode, setMode] = useState<SheetMode>("actions");
  const [nameDraft, setNameDraft] = useState(draft.name);
  const [busyAction, setBusyAction] = useState<BusyAction>(null);
  const [error, setError] = useState<string | null>(null);
  const android = /Android/i.test(navigator.userAgent);
  const displayName = draft.name || t("Untitled project");
  const busy = busyAction !== null;

  const run = async (
    kind: Exclude<BusyAction, null>,
    action: () => void | Promise<unknown>,
    failureMessage: string,
  ) => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusyAction(kind);
    setError(null);
    try {
      const result = await action();
      if (isFailureResult(result)) {
        setError(failureMessage);
        return;
      }
    } catch {
      setError(failureMessage);
      return;
    } finally {
      busyRef.current = false;
      setBusyAction(null);
    }
    onClose();
  };

  const showActions = () => {
    setMode("actions");
    setNameDraft(draft.name);
    setError(null);
  };

  const showRename = () => {
    if (busy || !onRename) return;
    setNameDraft(draft.name);
    setError(null);
    setMode("rename");
  };

  const submitRename = () => {
    if (!onRename) return;
    const name = nameDraft.trim();
    if (!name || name === draft.name.trim()) return;
    void run(
      "rename",
      () => onRename(draft, name),
      t("Could not rename this draft. Try again."),
    );
  };

  const handleOpenChange = (open: boolean) => {
    if (!open && !busy) onClose();
  };

  const trimmedName = nameDraft.trim();

  return (
    <Dialog open onOpenChange={handleOpenChange}>
      <DialogContent
        ref={contentRef}
        hideCloseButton
        aria-describedby={undefined}
        className="mobile-editor-sheet mobile-project-actions-sheet"
        overlayClassName="mobile-editor-sheet-scrim"
        data-platform={android ? "android" : "ios"}
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          contentRef.current?.focus({ preventScroll: true });
        }}
      >
        <div className="mobile-sheet-grabber" aria-hidden>
          <span />
        </div>
        <div className="mobile-sheet-heading">
          <DialogTitle className="max-w-[70%] truncate" title={displayName}>
            {displayName}
          </DialogTitle>
          <Button
            type="button"
            variant="ghost"
            onClick={onClose}
            disabled={busy}
            aria-label={t("Close project actions")}
          >
            {android ? <MobileEditorIcon name="close" size={20} /> : t("Done")}
          </Button>
        </div>
        <ScrollArea className="mobile-sheet-scroll">
          <div className="mobile-tools-content">
            {mode === "actions" && (
              <>
                <Button
                  type="button"
                  variant="ghost"
                  className={rowClassName}
                  disabled={busy}
                  onClick={() =>
                    void run("open", () => onOpen(draft), t("Could not open this draft. Try again."))
                  }
                >
                  <FolderOpen size={18} aria-hidden />
                  <span>{t("Open")}</span>
                </Button>
                {onRename && (
                  <Button
                    type="button"
                    variant="ghost"
                    className={rowClassName}
                    disabled={busy}
                    onClick={showRename}
                  >
                    <Pencil size={18} aria-hidden />
                    <span>{t("Rename")}</span>
                  </Button>
                )}
                {onDuplicate && (
                  <Button
                    type="button"
                    variant="ghost"
                    className={rowClassName}
                    disabled={busy}
                    onClick={() =>
                      void run(
                        "duplicate",
                        () => onDuplicate(draft),
                        t("Could not duplicate this draft. Try again."),
                      )
                    }
                  >
                    <Copy size={18} aria-hidden />
                    <span>{t("Duplicate")}</span>
                  </Button>
                )}
                {onShare && (
                  <Button
                    type="button"
                    variant="ghost"
                    className={rowClassName}
                    disabled={busy}
                    onClick={() =>
                      void run(
                        "share",
                        () => onShare(draft),
                        t("Could not share or export this draft. Try again."),
                      )
                    }
                  >
                    <Share2 size={18} aria-hidden />
                    <span>{t("Share / export package")}</span>
                  </Button>
                )}
                {onDelete && (
                  <Button
                    type="button"
                    variant="ghost"
                    className={rowClassName}
                    style={{ color: "#f27b7f" }}
                    disabled={busy}
                    onClick={() => {
                      if (busy) return;
                      setError(null);
                      setMode("confirm-delete");
                    }}
                  >
                    <Trash2 size={18} aria-hidden />
                    <span>{t("Delete")}</span>
                  </Button>
                )}
                {error && (
                  <p role="alert" style={{ color: "#f27b7f", margin: 0 }}>
                    {error}
                  </p>
                )}
              </>
            )}
            {mode === "rename" && onRename && (
              <form
                className="flex flex-col gap-4"
                onSubmit={(event) => {
                  event.preventDefault();
                  submitRename();
                }}
              >
                <label className="flex flex-col gap-2">
                  <span>{t("Project name")}</span>
                  <Input
                    aria-label={t("Project name")}
                    placeholder={t("Project name")}
                    value={nameDraft}
                    disabled={busy}
                    autoFocus
                    onFocus={(event) => event.currentTarget.select()}
                    onChange={(event) => setNameDraft(event.currentTarget.value)}
                    onKeyDown={(event) => {
                      if (event.key === "Escape") {
                        event.preventDefault();
                        event.stopPropagation();
                        showActions();
                      }
                    }}
                  />
                </label>
                {error && (
                  <p role="alert" style={{ color: "#f27b7f", margin: 0 }}>
                    {error}
                  </p>
                )}
                <div className="flex gap-3">
                  <Button
                    type="button"
                    variant="ghost"
                    className="flex-1"
                    disabled={busy}
                    onClick={showActions}
                  >
                    {t("Cancel")}
                  </Button>
                  <Button
                    type="submit"
                    className="flex-1"
                    disabled={busy || !trimmedName || trimmedName === draft.name.trim()}
                  >
                    {busyAction === "rename" ? t("Saving…") : t("Save")}
                  </Button>
                </div>
              </form>
            )}
            {mode === "confirm-delete" && onDelete && (
              <div className="flex flex-col gap-4">
                <p style={{ margin: 0, fontWeight: 600 }}>
                  {t("Delete {name}?", { name: displayName })}
                </p>
                <p style={{ margin: 0 }}>
                  {t("The saved draft will be permanently deleted. This can't be undone.")}
                </p>
                {error && (
                  <p role="alert" style={{ color: "#f27b7f", margin: 0 }}>
                    {error}
                  </p>
                )}
                <div className="flex gap-3">
                  <Button
                    type="button"
                    variant="ghost"
                    className="flex-1"
                    disabled={busy}
                    onClick={showActions}
                  >
                    {t("Cancel")}
                  </Button>
                  <Button
                    type="button"
                    variant="destructive"
                    className="flex-1"
                    disabled={busy}
                    onClick={() =>
                      void run(
                        "delete",
                        () => onDelete(draft),
                        t("Could not delete this draft. Try again."),
                      )
                    }
                  >
                    {busyAction === "delete" ? t("Deleting…") : t("Delete")}
                  </Button>
                </div>
              </div>
            )}
          </div>
        </ScrollArea>
      </DialogContent>
    </Dialog>
  );
}
