package com.aacourier.app;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.NetworkRequest;
import android.os.IBinder;

/**
 * 无感待命服务（前台服务——观察车机网络，到位即自动开桥）。
 *
 * 链条：WiFi 接入（任意——家庭网扫描无车即静默）→ mDNS 发现车机（或
 * 回退探活已存地址）→ 确保 AA head unit server（无障碍自动化；后台
 * 直启被 BAL 拒时发通知引导）→ 自动启动 {@link AaBridgeService}。
 * 离车（网络失联/会话断）→ 桥自清 → 本服务继续待命。
 *
 * 启动：开机链（AaBootService）或 App 内「无感模式」开关。
 */
public class AaWatcherService extends Service {

    private static final String CHANNEL = "aacourier_watcher";
    private static final int NOTI_ID = 5;
    private ConnectivityManager cm;
    private ConnectivityManager.NetworkCallback callback;
    private volatile boolean checking = false;

    public static void start(Context ctx) {
        try {
            ctx.startForegroundService(new Intent(ctx, AaWatcherService.class));
        } catch (Throwable t) {
            android.util.Log.e("AACourier", "待命服务启动失败", t);
        }
    }

    /// 车机 BT 触发（BtTriggerReceiver / 手动测试）：warm = 预热 AA server
    /// （BT 比 WiFi 早——server 自动化先行，WiFi 加入后网络回调接桥）。
    public static void trigger(Context ctx) {
        try {
            ctx.startForegroundService(new Intent(ctx, AaWatcherService.class)
                    .putExtra("warm", true));
        } catch (Throwable t) {
            android.util.Log.e("AACourier", "BT 触发启动失败", t);
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            NotificationChannel ch = new NotificationChannel(
                    CHANNEL, "AACourier 待命", NotificationManager.IMPORTANCE_MIN);
            nm.createNotificationChannel(ch);
        }
        cm = getSystemService(ConnectivityManager.class);
    }

    private final android.os.Handler selfHeal = new android.os.Handler();
    /// 周期自愈：server 意外死（AA 被杀等——AA 17.4+ 唯一 App 入口是
    /// 手动 server，此为自动化极限）→ 自动重拉；桥在跑时跳过。
    private final Runnable healLoop = new Runnable() {
        @Override
        public void run() {
            selfHeal.postDelayed(this, 60000);
            if (bridgeRunning) {
                try {
                    String st = MainActivity.bridgeStatus();
                    if (st != null && st.contains("AA 连接失败")) {
                        updateNoti("AA server 失联——自愈重拉…");
                        checkNow("自愈");
                    }
                } catch (Throwable ignored) {
                }
                return;
            }
            checkNow("周期");
        }
    };
    private volatile boolean bridgeRunning = false;

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        startForeground(NOTI_ID, noti("待命中——等待车机网络"));
        registerCallback();
        boolean warm = intent != null && intent.getBooleanExtra("warm", false);
        // 启动即查一轮（也供手动 CHECK 测试路径）
        checkNow(warm ? "蓝牙触发" : "服务启动");
        if (warm) {
            // 预热 AA server（BT 时刻 WiFi 多半未连——server 自动化先行；
            // WiFi 加入后网络回调的 checkNow 直接可用）
            updateNoti("BT 触发——预热 AA server…");
            new Thread(() -> {
                if (!probeAa()) {
                    boolean ok = ensureAaServer();
                    updateNoti(ok ? "server 预热完成 ✓——等车机网络"
                            : "server 预热未成（等网络回调再试/通知兜底）");
                } else {
                    updateNoti("server 已在跑 ✓——等车机网络");
                }
            }, "aacourier-warm").start();
        }
        selfHeal.removeCallbacks(healLoop);
        selfHeal.postDelayed(healLoop, 60000);
        return START_STICKY;
    }

    @Override
    public void onDestroy() {
        selfHeal.removeCallbacks(healLoop);
        if (callback != null && cm != null) {
            try {
                cm.unregisterNetworkCallback(callback);
            } catch (Throwable ignored) {
            }
        }
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    /// WiFi 网络回调：不要求 INTERNET 能力（车机软 AP 常无上游——只看
    /// TRANSPORT_WIFI）。onAvailable → 查一轮；onLost → 回待命。
    private void registerCallback() {
        if (callback != null || cm == null) {
            return;
        }
        callback = new ConnectivityManager.NetworkCallback() {
            @Override
            public void onAvailable(Network network) {
                checkNow("网络接入");
            }

            @Override
            public void onLost(Network network) {
                updateNoti("待命中——等待车机网络");
            }
        };
        try {
            cm.registerNetworkCallback(new NetworkRequest.Builder()
                    .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
                    .build(), callback);
        } catch (Throwable t) {
            android.util.Log.e("AACourier", "网络回调注册失败", t);
        }
    }

    /// 查一轮：mDNS 扫描（真机网络）→ 回退探活已存地址 → 找到车机 →
    /// 确保 AA server → 开桥。全程后台（Activity 不需要可见）。
    private synchronized void checkNow(String reason) {
        if (checking) {
            return;
        }
        checking = true;
        updateNoti("检查中（" + reason + "）…");
        new Thread(() -> {
            try {
                String car = findCar();
                if (car == null) {
                    updateNoti("待命中——等待车机网络（" + reason + " 无车机）");
                    return;
                }
                updateNoti("发现车机 " + car + "——确保 AA server…");
                if (!ensureAaServer()) {
                    // 后台直启被 BAL 拒（部分机型）→ 通知引导一次点击
                    notifyServerTap(car);
                    updateNoti("待命中——server 需一次点击（见通知）");
                    return;
                }
                updateNoti("开桥 → " + car);
                getSharedPreferences("aacourier", MODE_PRIVATE)
                        .edit().putString("car", car).apply();
                startForegroundService(new Intent(this, AaBridgeService.class)
                        .putExtra(AaBridgeService.EXTRA_CAR, car)
                        .putExtra(AaBridgeService.EXTRA_RUN_SECS, 3600));
                bridgeRunning = true;
                updateNoti("桥已启动 ✓ " + car);
            } catch (Throwable t) {
                android.util.Log.e("AACourier", "检查异常", t);
                updateNoti("待命中（检查异常: " + t + "）");
            } finally {
                checking = false;
            }
        }, "aacourier-watch").start();
    }

    /// 找车机：mDNS 扫描（SCREEN 特征端点）→ 失败/空则探活已存地址。
    private String findCar() {
        // mDNS（真机网络有效；模拟器/受限环境返回 ERR——走回退）
        try {
            String out = MainActivity.scanCars("wlan0", 4000);
            if (out != null && !out.isEmpty() && !out.startsWith("ERR:")) {
                String first = out.split(";")[0];
                return first.substring(first.indexOf('@') + 1);
            }
        } catch (Throwable ignored) {
        }
        // 回退：已存地址 TCP 探活（连过一次的车）
        String saved = getSharedPreferences("aacourier", MODE_PRIVATE).getString("car", "");
        if (saved != null && saved.contains(":") && probe(saved)) {
            return saved;
        }
        return null;
    }

    private boolean probe(String hostPort) {
        try (java.net.Socket s = new java.net.Socket()) {
            String[] hp = hostPort.split(":");
            s.connect(new java.net.InetSocketAddress(hp[0], Integer.parseInt(hp[1])), 400);
            return true;
        } catch (Throwable t) {
            return false;
        }
    }

    /// 确保 AA server——**零网络探测**（单连接槽真机实证）：触发无障碍
    /// 自动化（幂等——菜单显示 Stop 即已在跑），等 lastActionAt 出结果。
    /// 后台直启被 BAL 拒时返回 false（走通知兜底）。
    private boolean ensureAaServer() {
        long since = System.currentTimeMillis();
        AaAutoService.armed = true;
        try {
            startActivity(new Intent("com.google.android.projection.gearhead.SETTINGS")
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        } catch (Throwable t) {
            android.util.Log.w("AACourier", "AA 设置直启被拒（BAL）: " + t);
            AaAutoService.armed = false;
            return false;
        }
        for (int i = 0; i < 15; i++) {
            try { Thread.sleep(1000); } catch (InterruptedException e) { return false; }
            if (AaAutoService.lastActionAt > since) {
                String last = AaAutoService.lastAction;
                return last.contains("已点击") || last.contains("已运行");
            }
        }
        AaAutoService.armed = false;
        return false;
    }

    /// 协议级探测（裸 TCP 会楔死单连接槽——见 MainActivity.probeAaServer 注）。
    private boolean probeAa() {
        return MainActivity.probeAaServer();
    }

    /// server 一次点击兜底：高优通知（点了走 MainActivity autostart 全自动）。
    private void notifyServerTap(String car) {
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm == null) {
            return;
        }
        Intent open = new Intent(this, MainActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                .putExtra("autostart", true);
        PendingIntent pi = PendingIntent.getActivity(this, 6, open,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        Notification n = new Notification.Builder(this, "aacourier_boot")
                .setSmallIcon(android.R.drawable.stat_sys_data_bluetooth)
                .setContentTitle("AACourier 需要一次点击")
                .setContentText("车机已发现（" + car + "）——点此自动启动 server 并连接")
                .setContentIntent(pi)
                .setAutoCancel(true)
                .build();
        nm.notify(7, n);
    }

    private Notification noti(String text) {
        Intent open = new Intent(this, MainActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        PendingIntent pi = PendingIntent.getActivity(this, 8, open,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Builder(this, CHANNEL)
                .setSmallIcon(android.R.drawable.stat_sys_data_bluetooth)
                .setContentTitle("AACourier 无感待命")
                .setContentText(text)
                .setContentIntent(pi)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .build();
    }

    private void updateNoti(String text) {
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            nm.notify(NOTI_ID, noti(text));
        }
        android.util.Log.i("AACourier", "待命: " + text);
    }
}
