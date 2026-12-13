import { SpotlightTour } from "./SpotlightTour";
import { MoGraphTour } from "./MoGraphTour";
import { usePhoneEditor } from "../../../hooks/usePhoneEditor";
import { isNativeMobile } from "../../../native/capacitor-bridge";

/** Both tours, in one lazily loaded chunk (see tour-launch.ts for when the editor mounts it). */
export default function TourHost() {
  const phone = usePhoneEditor();
  // The tours describe the desktop layout (tools left, playback center, ...) and their
  // full-screen overlay blocks every tap on the phone editor. Like the onboarding band
  // (useOnboardingGate), they are desktop-only: suppress them entirely on the phone
  // editor and in the native mobile shell.
  if (phone || isNativeMobile()) {
    return null;
  }
  return (
    <>
      <SpotlightTour />
      <MoGraphTour />
    </>
  );
}
