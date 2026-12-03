package dev.aacourier.wifiprobe;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** 触发器：`adb shell am broadcast -a dev.aacourier.wifiprobe.REQUEST [--es ssid NAME]`。 */
public class ProbeReceiver extends BroadcastReceiver {
    @Override public void onReceive(Context ctx, Intent intent) {
        String ssid = intent.getStringExtra("ssid");
        if (ssid == null) ssid = "AndroidWifi";
        Probe.request(ctx, ssid);
    }
}
