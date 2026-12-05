package com.aacourier.app;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.os.IBinder;

/**
 * 开机后的前台服务：发"就绪"通知（点通知 → MainActivity 自动跑全套：
 * 一键启动 AA server → 自动开始桥接）。同时先试一把 BAL 直启（
 * Android 10+ 多半被拒——拒了靠通知）。
 */
public class AaBootService extends Service {

    private static final String CHANNEL = "aacourier_boot";

    @Override
    public void onCreate() {
        super.onCreate();
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            NotificationChannel ch = new NotificationChannel(
                    CHANNEL, "AACourier 就绪", NotificationManager.IMPORTANCE_HIGH);
            nm.createNotificationChannel(ch);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        android.util.Log.i("AACourier", "AaBootService 启动——发就绪通知 + 试直启");
        Intent open = new Intent(this, MainActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                .putExtra("autostart", true);
        PendingIntent pi = PendingIntent.getActivity(this, 1, open,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        Notification n = new Notification.Builder(this, CHANNEL)
                .setSmallIcon(android.R.drawable.stat_sys_data_bluetooth)
                .setContentTitle("AACourier 就绪")
                .setContentText("点此自动启动 AA server 并连接车机（上次配置）")
                .setContentIntent(pi)
                .setAutoCancel(true)
                .build();
        startForeground(1, n);

        // 先试零点路径：直接拉起 MainActivity 自动流程（Android 10+ 后台
        // 活动限制多半拒——拒了通知兜底）
        try {
            startActivity(open);
        } catch (Throwable ignored) {
        }
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
