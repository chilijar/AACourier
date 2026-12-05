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
    public static final String EXTRA_AA = "aa";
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
        String aaRemote = intent == null ? "" : intent.getStringExtra(EXTRA_AA);
        int runSecs = intent == null ? 3600 : intent.getIntExtra(EXTRA_RUN_SECS, 3600);
        String storage = getFilesDir().getAbsolutePath() + "/homekit.bin";
        startForeground(2, buildNotification("启动中（车机 " + car + "）"));
        // 盒形态（EXTRA_AA 非空）：AA 源是远程手机（同网段 5277），无 Shizuku/
        // 中继/无障碍那些手机形态组件——全部跳过
        final boolean boxMode = aaRemote != null && !aaRemote.isEmpty();
        // AA 入口地址：Shizuku 中继（5280，shell uid——AA 18.1+ uid 墙的桥）
        // 优先；不可用回退直连（AA ≤17.8 形态）
        if (!boxMode) {
            boolean needsPerm = ShizukuRelay.needsPermission();
            if (needsPerm) {
                updateNotification("Shizuku 未授权——弹授权（一次）");
                ShizukuRelay.requestPermission();
                // 等授权结果（用户点允许）
                for (int i = 0; i < 20 && !ShizukuRelay.available(); i++) {
                    try { Thread.sleep(500); } catch (InterruptedException e) { return START_NOT_STICKY; }
                }
            }
        }
        // relay 地址决策挪到桥线程（portAlive 网络调用不能在主线程——
        // NetworkOnMainThreadException 被吞 → 恒走直连，真机实证）
        // （决策已内联到下方桥线程）

        // 桥线程（JNI 全局状态——Activity 与 Service 共用）
        new Thread(() -> {
            String aaAddr;
            if (boxMode) {
                // 盒形态：直连远程手机（AA 18.1 的 uid 墙只管本机连接——
                // 远程连接是本形态的关键实证点）
                aaAddr = aaRemote;
                android.util.Log.i("AACourier", "盒形态：AA 源 " + aaAddr + "（远程直连）");
            } else if (ShizukuRelay.portAlive(ShizukuRelay.AA_RELAY_PORT)) {
                // relay 决策（离主线程）：5280 活着走 shell 通道；否则直连
                aaAddr = "127.0.0.1:" + ShizukuRelay.AA_RELAY_PORT;
                android.util.Log.i("AACourier", "中继在线（5280）——shell 通道");
            } else {
                aaAddr = "127.0.0.1:" + ShizukuRelay.AA_SERVER_PORT;
                android.util.Log.i("AACourier", "中继不在线——直连 5277（17.8 形态）");
            }
            try {
                MainActivity.startBridge(aaAddr, car, storage, runSecs);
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
        ShizukuRelay.stopRelay();
        try {
            MainActivity.stopBridge();
        } catch (Throwable ignored) {
        }
        started = false;
        super.onDestroy();
    }

    private boolean ShizukuBinderAliveButNoGrant() {
        try {
            return rikka.shizuku.Shizuku.pingBinder()
                    && rikka.shizuku.Shizuku.checkSelfPermission()
                    != android.content.pm.PackageManager.PERMISSION_GRANTED;
        } catch (Throwable t) {
            return false;
        }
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
