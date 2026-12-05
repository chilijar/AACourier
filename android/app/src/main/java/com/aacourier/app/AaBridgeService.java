package com.aacourier.app;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.os.IBinder;

/**
 * 后台桥服务（前台服务形态——锁屏/切走/划掉 App 均不断流）。
 *
 * 桥本体是纯网络活（aahost + AirPlay + 四流转发）——不需要任何 UI；
 * 常驻通知显示状态（2 秒一刷），通知「停止」动作可收尾。
 * Activity 只是配置入口（② 把参数交给本服务后即可退出）。
 */
public class AaBridgeService extends Service {

    public static final String EXTRA_CAR = "car";
    public static final String EXTRA_RUN_SECS = "runSecs";
    private static final String CHANNEL = "aacourier_bridge";
    private volatile boolean started = false;

    @Override
    public void onCreate() {
        super.onCreate();
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            NotificationChannel ch = new NotificationChannel(
                    CHANNEL, "AACourier 车机桥", NotificationManager.IMPORTANCE_LOW);
            nm.createNotificationChannel(ch);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && intent.getBooleanExtra("stop", false)) {
            stopSelf();
            return START_NOT_STICKY;
        }
        if (started) {
            updateNotification("桥已在运行");
            return START_NOT_STICKY;
        }
        started = true;

        String car = intent == null ? "" : intent.getStringExtra(EXTRA_CAR);
        int runSecs = intent == null ? 3600 : intent.getIntExtra(EXTRA_RUN_SECS, 3600);
        String storage = getFilesDir().getAbsolutePath() + "/homekit.bin";
        startForeground(2, buildNotification("启动中（车机 " + car + "）"));

        // 桥线程（JNI 全局状态——Activity 与 Service 共用）
        new Thread(() -> {
            try {
                MainActivity.startBridge("127.0.0.1:5277", car, storage, runSecs);
            } catch (Throwable t) {
                android.util.Log.e("AACourier", "桥启动异常", t);
                updateNotification("启动失败: " + t);
            }
            android.util.Log.i("AACourier", "桥线程结束，进入状态轮询");
            // 状态轮询直到桥收尾（状态含 失败/收尾/结束 时轮询退出）
            for (int i = 0; i < runSecs / 2 + 30; i++) {
                String s = MainActivity.bridgeStatus();
                if (s.contains("收尾") || s.contains("结束") || s.contains("失败")) {
                    updateNotification(s + "（服务退出——可重开 App 再启动）");
                    stopSelf();
                    return;
                }
                updateNotification(s);
                try { Thread.sleep(2000); } catch (InterruptedException e) { return; }
            }
            stopSelf();
        }, "aacourier-bridge").start();
        return START_NOT_STICKY;
    }

    @Override
    public void onDestroy() {
        try {
            MainActivity.stopBridge();
        } catch (Throwable ignored) {
        }
        started = false;
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    private Notification buildNotification(String text) {
        Intent open = new Intent(this, MainActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        PendingIntent pi = PendingIntent.getActivity(this, 3, open,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        Intent stop = new Intent(this, AaBridgeService.class).putExtra("stop", true);
        PendingIntent stopPi = PendingIntent.getService(this, 4, stop,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Builder(this, CHANNEL)
                .setSmallIcon(android.R.drawable.stat_sys_data_bluetooth)
                .setContentTitle("AACourier 桥运行中")
                .setContentText(text)
                .setContentIntent(pi)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .addAction(new Notification.Action.Builder(
                        null, "停止", stopPi).build())
                .build();
    }

    private void updateNotification(String text) {
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            nm.notify(2, buildNotification(text));
        }
    }

}
