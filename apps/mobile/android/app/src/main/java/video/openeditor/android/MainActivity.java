package video.openeditor.android;

import android.os.Bundle;
import com.getcapacitor.BridgeActivity;

public class MainActivity extends BridgeActivity {

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        // Capacitor's BridgeActivity (8.x) registerPlugin() only queues the
        // class on the bridge builder; the plugins are instantiated and
        // load()ed from that queue inside super.onCreate(). Registration
        // must therefore happen BEFORE super.onCreate() or it never lands.
        registerPlugin(IntakePlugin.class);
        registerPlugin(MediaStorePlugin.class);
        registerPlugin(SettingsPlugin.class);
        super.onCreate(savedInstanceState);
    }
}
