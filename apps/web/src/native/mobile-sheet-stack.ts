/**
 * Close-stack for parent-controlled mobile sheets (AI / Export / Captions).
 *
 * Those sheets are Radix dialogs driven by `open`/`onOpenChange` props owned
 * by their parents, so the Android back handler cannot reach them through a
 * store. Each sheet registers a close callback while open; the last
 * registration is the topmost sheet.
 *
 * `closeTopMobileSheet` pops the topmost registration before invoking it, so
 * a close that unmounts (or keeps mounted) the sheet cannot be invoked twice
 * by repeated back presses. The unregister function returned by
 * `pushMobileSheetClose` removes exactly that registration and is a no-op
 * once it has been popped.
 *
 * Framework-free by design: sheets register `() => onOpenChange(false)`.
 */

export type MobileSheetCloseHandler = () => void;

interface MobileSheetRegistration {
  close: MobileSheetCloseHandler;
}

const registrations: MobileSheetRegistration[] = [];

/** Registers `close` as the topmost sheet-close callback. Returns its unregister function. */
export function pushMobileSheetClose(close: MobileSheetCloseHandler): () => void {
  const registration: MobileSheetRegistration = { close };
  registrations.push(registration);
  return () => {
    const index = registrations.indexOf(registration);
    if (index !== -1) registrations.splice(index, 1);
  };
}

/** Pops and invokes the topmost registered close callback. Returns false when no sheet is registered. */
export function closeTopMobileSheet(): boolean {
  const registration = registrations.pop();
  if (!registration) return false;
  registration.close();
  return true;
}
