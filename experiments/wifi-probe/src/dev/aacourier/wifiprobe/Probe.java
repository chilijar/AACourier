package dev.aacourier.wifiprobe;

import android.content.Context;
import android.location.LocationManager;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.NetworkRequest;
import android.net.wifi.WifiNetworkSpecifier;
import android.util.Log;

/**
 * WiFi specifier 弹窗行为探测（Phase 1a 实测项，见 PLAN.md 风险 5b）。
 *
 * 要回答的问题：同一 App 重复 requestNetwork 同一网络，系统确认框是每次都弹还是只弹一次。
 * 形态对齐真实 Courier：请求与回调长期持有不释放（前台服务常持句柄）。
 */
public final class Probe {
    private static final String TAG = "WiFiProbe";
    private static int count = 0;
    /** 持有最近的回调，模拟 Courier 常持句柄不注销。 */
    private static ConnectivityManager.NetworkCallback activeCb = null;

    public static synchronized void request(Context ctx, String ssid) {
        count++;
        Log.i(TAG, "REQUEST#" + count + " ssid=" + ssid
                + " locationEnabled=" + locationEnabled(ctx)
                + " wifiEnabled=" + wifiEnabled(ctx));
        ConnectivityManager cm =
                (ConnectivityManager) ctx.getSystemService(Context.CONNECTIVITY_SERVICE);

        WifiNetworkSpecifier specifier = new WifiNetworkSpecifier.Builder()
                .setSsid(ssid) // 模拟器虚拟开放网络；带密码形态留真车阶段
                .build();
        NetworkRequest req = new NetworkRequest.Builder()
                .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
                .removeCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                .setNetworkSpecifier(specifier)
                .build();

        ConnectivityManager.NetworkCallback cb = new ConnectivityManager.NetworkCallback() {
            @Override public void onAvailable(Network n) {
                Log.i(TAG, "REQUEST#" + count + " onAvailable net=" + n);
            }
            @Override public void onUnavailable() {
                Log.i(TAG, "REQUEST#" + count + " onUnavailable");
            }
            @Override public void onLost(Network n) {
                Log.i(TAG, "REQUEST#" + count + " onLost net=" + n);
            }
        };
        activeCb = cb;
        cm.requestNetwork(req, cb);
        Log.i(TAG, "REQUEST#" + count + " submitted");
    }

    private static boolean locationEnabled(Context ctx) {
        try {
            LocationManager lm = (LocationManager) ctx.getSystemService(Context.LOCATION_SERVICE);
            return lm != null && lm.isLocationEnabled();
        } catch (Throwable t) {
            return false;
        }
    }

    private static boolean wifiEnabled(Context ctx) {
        try {
            android.net.wifi.WifiManager wm =
                    (android.net.wifi.WifiManager) ctx.getApplicationContext()
                            .getSystemService(Context.WIFI_SERVICE);
            return wm != null && wm.isWifiEnabled();
        } catch (Throwable t) {
            return false;
        }
    }

    private Probe() {}
}
