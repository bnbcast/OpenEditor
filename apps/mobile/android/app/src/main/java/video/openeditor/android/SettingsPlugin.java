package video.openeditor.android;

import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.provider.Settings;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;

/**
 * Opens this app's Android App-info page ({@code ACTION_APPLICATION_DETAILS_SETTINGS}
 * for this package), where the user can re-enable the microphone after denying it —
 * a denied WebView permission cannot be re-granted from inside the page, so the
 * denied voice-over flow deep-links here instead.
 *
 * Registration is the integrator's job, alongside the T115 intake plugin:
 * MainActivity (intentionally untouched by this change) should call
 * {@code registerPlugin(SettingsPlugin.class);} next to the intake plugin's
 * registration. Until then the JS helper no-ops.
 */
@CapacitorPlugin(name = "OpenEditorSettings")
public class SettingsPlugin extends Plugin {

    @PluginMethod
    public void openAppSettings(PluginCall call) {
        try {
            Context context = getContext();
            Intent intent = new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS);
            intent.setData(Uri.fromParts("package", context.getPackageName(), null));
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            context.startActivity(intent);
        } catch (RuntimeException appDetailsError) {
            // No app-details activity on this build (ActivityNotFoundException is a
            // RuntimeException): fall back to the top-level Settings list, from
            // where App info is one tap away.
            try {
                Context context = getContext();
                Intent fallback = new Intent(Settings.ACTION_SETTINGS);
                fallback.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                context.startActivity(fallback);
            } catch (RuntimeException fallbackError) {
                call.reject("Could not open app settings", fallbackError);
                return;
            }
        }
        call.resolve();
    }
}
