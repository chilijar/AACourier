package dev.aacourier.wifiprobe;

import android.app.Activity;
import android.os.Bundle;
import android.util.Log;

/** 空壳 Activity：请求由 am broadcast 精确触发（含跨进程存活性）。 */
public class Main extends Activity {
    @Override protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        Log.i("WiFiProbe", "activity created (process alive)");
    }
}
