import { lazy, Suspense, useEffect, useRef, useState } from "react";
import {
  Button, Input, ScrollArea, DropdownMenu, DropdownMenuTrigger,
  DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator,
} from "@openreel/ui";
import { useT } from "@openreel/i18n/react";
import { translateNow } from "@openreel/i18n/translate";
import { Film, PlayCircle, LoaderCircle } from "lucide-react";
import { MobileHomeIcon } from "./MobileHomeIcon";
import { checkForRecovery, autoSaveManager, type AutoSaveMetadata } from "../../services/auto-save";
import { saveCurrentProjectForReplacement } from "../../services/project-replacement";
import { getProjectPreview } from "../../services/project-preview-cache";
import { useProjectStore } from "../../stores/project-store";
import { useUIStore } from "../../stores/ui-store";
import { useSettingsStore } from "../../stores/settings-store";
import { useEditorWorkspaceStore } from "../../stores/editor-workspace-store";
import { useOnboardingStore } from "../../stores/onboarding-store";
import { useRouter } from "../../hooks/use-router";
import { usePhoneEditor } from "../../hooks/usePhoneEditor";
import { toast } from "../../stores/notification-store";
import { isNativeMobile } from "../../native/capacitor-bridge";
import { pickMediaFiles, MEDIA_FILE_ACCEPT } from "../../native/media-picker";
import "./mobile-project-home.css";

const TemplateGallery = lazy(() => import("./TemplateGallery").then(m => ({ default: m.TemplateGallery })));
const SettingsDialog = lazy(() => import("../editor/settings/SettingsDialog").then(m => ({ default: m.SettingsDialog })));
type HomeTab = "projects" | "templates" | "learn";
const formats = [
  { label: "Horizontal · 16:9", width: 1920, height: 1080 },
  { label: "Vertical · 9:16", width: 1080, height: 1920 },
  { label: "Square · 1:1", width: 1080, height: 1080 },
];

function savedAt(timestamp: number) {
  const elapsed = Math.max(0, Date.now() - timestamp);
  if (elapsed < 60_000) return translateNow("Edited just now");
  if (elapsed < 3_600_000) {
    return translateNow("Edited {minutes}m ago", { minutes: Math.floor(elapsed / 60_000) });
  }
  if (elapsed < 86_400_000) {
    return translateNow("Edited {hours}h ago", { hours: Math.floor(elapsed / 3_600_000) });
  }
  if (elapsed < 172_800_000) return translateNow("Yesterday");
  return new Date(timestamp).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}
function durationLabel(duration: number) {
  const seconds = Math.max(0, Math.floor(duration));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

export function MobileProjectHome({ initialTab }: { initialTab?: "templates" | "recent" }) {
  const t = useT();
  const [tab, setTab] = useState<HomeTab>(initialTab === "templates" ? "templates" : "projects");
  const [saves, setSaves] = useState<AutoSaveMetadata[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState(false);
  const [loadAttempt, setLoadAttempt] = useState(0);
  const [opening, setOpening] = useState<string | null>(null);
  const [showAll, setShowAll] = useState(false);
  const [searching, setSearching] = useState(false);
  const [query, setQuery] = useState("");
  const fileInput = useRef<HTMLInputElement>(null);
  const operation = useRef(false);
  const { navigate } = useRouter();
  const settingsOpen = useSettingsStore(s => s.settingsOpen);
  const android = /Android/i.test(navigator.userAgent);
  const nativeMobile = isNativeMobile();
  const phone = usePhoneEditor();
  // TourHost renders null on the phone editor and in the native shell, so
  // the Learn-tab tour button would navigate to the editor and do nothing.
  const showTourButton = !phone && !nativeMobile;

  useEffect(() => {
    setTab(initialTab === "templates" ? "templates" : "projects");
    setShowAll(false);
  }, [initialTab]);

  useEffect(() => {
    let active = true;
    let request = 0;
    const load = async () => {
      const currentRequest = ++request;
      try {
        const snapshots = await checkForRecovery();
        const latest = new Map<string, AutoSaveMetadata>();
        for (const save of snapshots) {
          if (save.timestamp > (latest.get(save.projectId)?.timestamp ?? -Infinity)) latest.set(save.projectId, save);
        }
        if (active && request === currentRequest) { setSaves([...latest.values()].sort((a, b) => b.timestamp - a.timestamp)); setLoadError(false); }
      } catch {
        if (active && request === currentRequest) setLoadError(true);
      } finally { if (active && request === currentRequest) setLoading(false); }
    };
    void load();
    autoSaveManager.on("saved", load);
    return () => { active = false; autoSaveManager.off("saved", load); };
  }, [loadAttempt]);

  const preserveCurrent = async () => {
    await saveCurrentProjectForReplacement(useProjectStore.getState().project.id);
  };
  const startEmpty = async (format = formats[0]) => {
    if (operation.current) return;
    operation.current = true; setOpening("new");
    try {
      await preserveCurrent();
      useProjectStore.getState().createNewProject("New Project", { width: format.width, height: format.height, frameRate: 30 });
      // The format was chosen here: keep EmptyProjectStart from asking again.
      useOnboardingStore.getState().markFormatChosen(useProjectStore.getState().project.id);
      useEditorWorkspaceStore.getState().setSection("media");
      navigate("editor");
    } catch { toast.error(translateNow("Project could not be saved"), translateNow("Your current project is still open. Try saving it again.")); }
    finally { operation.current = false; setOpening(null); }
  };
  const openEditor = async (mode: "record" | "ai" | "tour") => {
    if (operation.current) return;
    if (!useProjectStore.getState().hasOpenProject) useProjectStore.getState().createNewProject("New Project");
    if (mode === "ai") useUIStore.getState().setPanelVisible("agentChat", true);
    if (mode === "record") useUIStore.getState().openModal("recorder");
    navigate("editor");
    if (mode === "tour") (await import("../editor/tour/useTour")).startTour();
  };
  const importFiles = async (files: File[]) => {
    if (!files.length || operation.current) return;
    operation.current = true; setOpening("import");
    try {
      await preserveCurrent();
      useProjectStore.getState().createNewProject("New Project");
      const projectId = useProjectStore.getState().project.id;
      useEditorWorkspaceStore.getState().setSection("media");
      navigate("editor");
      for (const file of files) {
        if (useProjectStore.getState().project.id !== projectId) break;
        const result = await useProjectStore.getState().importMedia(file);
        if (!result.success) toast.error(translateNow("Could not import {name}", { name: file.name }), result.error?.message);
      }
    } catch { toast.error(translateNow("Could not start the project"), translateNow("Your current project is still available. Try again.")); }
    finally { operation.current = false; setOpening(null); }
  };
  const chooseMedia = async () => {
    if (operation.current || opening) return;
    const native = isNativeMobile();
    if (!native) { fileInput.current?.click(); return; }
    // Block re-entry while the OS picker/conversion is in flight: the
    // button's disabled state keys off `opening` (importFiles sets it too,
    // but only after the picker returns).
    setOpening("import");
    try {
      const files = await pickMediaFiles().catch(() => [] as File[]);
      setOpening(null);
      await importFiles(files);
    } catch {
      setOpening(null);
    }
  };
  const openDraft = async (save: AutoSaveMetadata) => {
    if (operation.current) return;
    // A draft card for the open project resumes its live state, including unsaved edits.
    const current = useProjectStore.getState();
    if (current.hasOpenProject && current.project.id === save.projectId) { navigate("editor"); return; }
    operation.current = true;
    setOpening(save.id);
    try {
      await preserveCurrent();
      if (await useProjectStore.getState().recoverFromAutoSave(save.id)) navigate("editor");
      else toast.error(translateNow("Could not open this draft"), translateNow("The saved project is still available. Try again."));
    } catch { toast.error(translateNow("Could not open this draft"), translateNow("Try opening it again.")); }
    finally { operation.current = false; setOpening(null); }
  };
  const matching = saves.filter(save => save.projectName.toLowerCase().includes(query.trim().toLowerCase()));
  const visible = showAll || query ? matching : matching.slice(0, 4);

  return (
    <main className="mobile-project-home" data-platform={android ? "android" : "ios"}>
      <header className="mobile-project-header">
        <h1>{tab === "projects" ? t("Projects") : tab === "templates" ? t("Templates") : t("Learn")}</h1>
        <Button variant="ghost" size="icon" aria-label={t("Search projects")} onClick={() => { setTab("projects"); setSearching(!searching); if (searching) setQuery(""); }}><MobileHomeIcon name="search"/></Button>
        <Button variant="ghost" size="icon" aria-label={t("Settings")} onClick={() => useSettingsStore.getState().openSettings()}><MobileHomeIcon name="settings"/></Button>
      </header>
      <ScrollArea className="mobile-project-scroll">
        {tab === "projects" ? <div className="mobile-project-body">
          {searching && <Input autoFocus aria-label={t("Search drafts")} placeholder={t("Search projects")} value={query} onChange={e => setQuery(e.target.value)} onKeyDown={e => { if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); setQuery(""); setSearching(false); } }}/>} 
          <DropdownMenu>
            <DropdownMenuTrigger asChild><Button className="mobile-new-project" disabled={opening !== null}>
              <span className="mobile-new-icon"><MobileHomeIcon name="plus"/></span>
              <span><strong>{t("New project")}</strong><small>{t("Pick videos, photos and audio from your {source}", { source: android ? t("gallery") : t("library") })}</small></span>
            </Button></DropdownMenuTrigger>
            <DropdownMenuContent align="start" sideOffset={8} collisionPadding={16} className="mobile-new-project-menu">
              <DropdownMenuItem onSelect={() => void chooseMedia()}>{t("Choose videos, photos and audio…")}</DropdownMenuItem>
              <DropdownMenuSeparator/>
              {formats.map(format => <DropdownMenuItem key={format.label} onSelect={() => void startEmpty(format)}>{t("Start empty · {name}", { name: t(format.label) })}</DropdownMenuItem>)}
            </DropdownMenuContent>
          </DropdownMenu>
          <Input ref={fileInput} className="sr-only" type="file" tabIndex={-1} multiple accept={MEDIA_FILE_ACCEPT} aria-label={t("Media for a new project")} onChange={e => { const files = Array.from(e.target.files ?? []); e.target.value = ""; void importFiles(files); }}/>
          <div className="mobile-project-quick">
            {!nativeMobile && <Button variant="ghost" disabled={opening !== null} onClick={() => void openEditor("record")}><span><MobileHomeIcon name="record"/></span><strong>{t("Record")}</strong><small>{t("Camera or screen")}</small></Button>}
            <Button variant="ghost" disabled={opening !== null} className="is-ai" onClick={() => void openEditor("ai")}><span><MobileHomeIcon name="ai"/></span><strong>{t("AI edit")}</strong><small>{t("Describe it, we cut it")}</small></Button>
            <Button variant="ghost" onClick={() => setTab("templates")}><span><MobileHomeIcon name="templates"/></span><strong>{t("Templates")}</strong><small>{t("Swap in your clips")}</small></Button>
          </div>
          <section className="mobile-project-drafts" aria-label={t("Drafts")}>
            <div className="mobile-project-section-title"><h2>{t("Drafts")}</h2><Button variant="ghost" onClick={() => setShowAll(!showAll)}>{showAll ? t("Show less") : t("See all")}</Button></div>
            {loading ? <p role="status">{t("Loading drafts…")}</p> : loadError ? <div role="alert"><p>{t("Drafts could not be loaded.")}</p><Button variant="ghost" onClick={() => { setLoading(true); setLoadAttempt(value => value + 1); }}>{t("Retry")}</Button></div> : !visible.length ? <p className="mobile-project-empty">{query ? t("No projects match your search.") : t("Your saved projects will appear here.")}</p> : <div className="mobile-project-grid">
              {visible.map(save => {
                const preview = save.preview ?? getProjectPreview(save.projectId);
                return <Button variant="ghost" className="mobile-project-draft" key={save.projectId} disabled={opening !== null} aria-label={t("Open {name}", { name: save.projectName })} onClick={() => void openDraft(save)}>
                  <span className="mobile-project-thumbnail">
                    {preview?.thumbnailUrl ? <img src={preview.thumbnailUrl} alt="" loading="lazy"/> : <Film size={28} aria-hidden/>}
                    {opening === save.id && <LoaderCircle className="animate-spin" aria-label={t("Opening project")}/>}
                    {preview && <span>{durationLabel(preview.duration)}</span>}
                  </span>
                  <strong>{save.projectName}</strong><small>{savedAt(save.timestamp)}</small>
                </Button>;
              })}
            </div>}
          </section>
        </div> : tab === "templates" ? <div className="mobile-project-secondary"><Suspense fallback={<p role="status">{t("Loading templates…")}</p>}><TemplateGallery onTemplateApplied={() => navigate("editor")}/></Suspense></div> : <section className="mobile-project-learn">
          <PlayCircle size={32}/><h2>{t("Make your first edit")}</h2><p>{t("Import your media, arrange clips on the timeline, add titles and audio, then export your video.")}</p>
          {showTourButton && <Button onClick={() => void openEditor("tour")}>{t("Take the editor tour")}</Button>}
          <h2>{t("Your project stays editable")}</h2><p>{t("Use Undo to revisit a change. Open a clip’s properties to adjust its text, effects, animation or sound.")}</p>
          <h2>{t("Tips")}</h2>
          <ul className="mobile-project-learn-tips">
            <li>{t("Tap a clip to edit it · Pinch to zoom")}</li>
            <li>{t("Edit selected clip · trim, captions, audio & effects")}</li>
            <li>{t("Drag the cut between two clips; one extends, the other trims")}</li>
          </ul>
          <h2>{t("Keyboard Shortcuts")}</h2>
          <div className="mobile-project-learn-shortcuts">
            {[
              ["Play / pause", "Space"],
              ["Shuttle", "J K L"],
              ["Mark in / out", "I O"],
              ["Blade tool", "B"],
              ["Selection tool", "V"],
              ["Add marker", "M"],
              ["Undo", "⌘ Z"],
            ].map(([label, key]) => (
              <div key={label}>
                <span>{t(label)}</span>
                <kbd>{key}</kbd>
              </div>
            ))}
          </div>
        </section>}
      </ScrollArea>
      <nav className="mobile-project-nav" aria-label={t("Main")}>
        {([["projects", "Projects"], ["templates", "Templates"], ["learn", "Learn"]] as const).map(([value, label]) => <Button variant="ghost" aria-pressed={tab === value} className={tab === value ? "is-active" : ""} key={value} onClick={() => setTab(value)}><span><MobileHomeIcon name={value}/></span><small>{label}</small></Button>)}
      </nav>
      {settingsOpen && <Suspense fallback={null}><SettingsDialog/></Suspense>}
    </main>
  );
}
