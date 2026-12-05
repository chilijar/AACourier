package com.aacourier.app;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/**
 * 开机自启链的入口（head unit server 重启后必死——实测 5277 清零且 AA
 * App 不自启；本链把"点①"变成通知一点或零点）。
 *
 * 注意：App 须处于"非 stopped 态"（安装后至少启动过一次）才会收到
 * BOOT_COMPLETED。
 */
public class BootReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        if (!Intent.ACTION_BOOT_COMPLETED.equals(intent.getAction())) {
            return;
        }
        android.util.Log.i("AACourier", "BOOT_COMPLETED 收到——启动就绪服务");
        try {
            android.app.PendingIntent pi = null;
            context.startForegroundService(
                    new Intent(context, AaBootService.class));
        } catch (Throwable ignored) {
        }
    }
}
