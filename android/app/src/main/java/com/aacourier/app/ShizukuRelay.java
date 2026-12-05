package com.aacourier.app;

import android.content.ComponentName;
import android.content.Context;
import android.content.ServiceConnection;
import android.os.IBinder;

import java.io.File;
import java.net.Socket;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

import rikka.shizuku.Shizuku;

/**
 * AA 18.1+ uid 墙的 Shizuku 桥（docs/wireless-protocol.md §8.14）：
 * head unit server 只伺候 shell/root uid——经 Shizuku UserService（AIDL
 * 在 shell 侧实例化）exec librelay.so（监听 5280 → 搬运 5277），app 的
 * aahost 连 5280。
 *
 * Shizuku 不可用时回退直连 5277（AA ≤17.8 形态）。
 */
public class ShizukuRelay {

    public static final int AA_RELAY_PORT = 5280;
    private static boolean initialized = false;
    public static final int AA_SERVER_PORT = 5277;

    private static IRelay relayService;
    private static ServiceConnection connection;

    /// 注册 Shizuku binder listener（App 启动时一次——收 binder 后 API 生效）。
    public static void init(Context ctx) {
        if (initialized) return;
        initialized = true;
        try {
            Shizuku.addBinderReceivedListenerSticky(
                    () -> android.util.Log.i("AACourier", "Shizuku binder 已收到（API 可用）"),
                    new android.os.Handler(android.os.Looper.getMainLooper()));
            android.util.Log.i("AACourier", "Shizuku binder listener 已注册");
        } catch (Throwable t) {
            android.util.Log.e("AACourier", "Shizuku listener 注册失败", t);
        }
    }

    /** Shizuku 服务在跑且已授权。 */
    public static boolean available() {
        try {
            return Shizuku.pingBinder()
                    && Shizuku.checkSelfPermission() == android.content.pm.PackageManager.PERMISSION_GRANTED;
        } catch (Throwable t) {
            return false;
        }
    }

    /** Shizuku 在跑但未授权（引导请求——弹一次系统授权框）。 */
    public static boolean needsPermission() {
        try {
            return Shizuku.pingBinder()
                    && Shizuku.checkSelfPermission() != android.content.pm.PackageManager.PERMISSION_GRANTED;
        } catch (Throwable t) {
            return false;
        }
    }

    public static void requestPermission() {
        try {
            Shizuku.requestPermission(10);
        } catch (Throwable ignored) {
        }
    }

    /// 确保 shell 中继在跑（幂等）：bind UserService（shell 侧 exec 中继）
    /// → start() → 等端口就绪。失败 false（回退直连）。
    public static synchronized boolean ensureRelay(Context ctx) {
        if (portAlive(AA_RELAY_PORT)) {
            return true; // 上一轮中继还活着
        }
        if (!available()) {
            return false;
        }
        String relayPath = ctx.getApplicationInfo().nativeLibraryDir + "/librelay.so";
        if (!new File(relayPath).canExecute()) {
            android.util.Log.e("AACourier", "中继二进制不可执行: " + relayPath);
            return false;
        }
        // bind UserService（异步——闩等 5s）
        if (relayService == null && !bindRelayService(ctx)) {
            return false;
        }
        try {
            if (!relayService.start(relayPath, AA_RELAY_PORT, AA_SERVER_PORT)) {
                return false;
            }
        } catch (Throwable t) {
            android.util.Log.e("AACourier", "中继 start 失败", t);
            relayService = null;
            return false;
        }
        for (int i = 0; i < 24; i++) {
            if (portAlive(AA_RELAY_PORT)) {
                android.util.Log.i("AACourier", "Shizuku 中继就绪（5280→5277，shell uid）");
                return true;
            }
            try { Thread.sleep(250); } catch (InterruptedException e) { return false; }
        }
        android.util.Log.e("AACourier", "中继端口未就绪（6s）");
        return false;
    }

    private static boolean bindRelayService(Context ctx) {
        final CountDownLatch latch = new CountDownLatch(1);
        connection = new ServiceConnection() {
            @Override
            public void onServiceConnected(ComponentName name, IBinder service) {
                relayService = IRelay.Stub.asInterface(service);
                latch.countDown();
            }

            @Override
            public void onServiceDisconnected(ComponentName name) {
                relayService = null;
            }
        };
        try {
            Shizuku.UserServiceArgs args = new Shizuku.UserServiceArgs(
                    new ComponentName(ctx, RelayService.class))
                    .processNameSuffix("relay")
                    .version(1);
            Shizuku.bindUserService(args, connection);
        } catch (Throwable t) {
            android.util.Log.e("AACourier", "UserService bind 失败", t);
            return false;
        }
        try {
            if (!latch.await(5, TimeUnit.SECONDS) || relayService == null) {
                android.util.Log.e("AACourier", "UserService bind 超时");
                return false;
            }
        } catch (InterruptedException e) {
            return false;
        }
        return true;
    }

    public static synchronized void stopRelay() {
        if (relayService != null) {
            try {
                relayService.stop();
            } catch (Throwable ignored) {
            }
        }
        if (connection != null) {
            try {
                // unbind（进程会随之收尾）
                Shizuku.unbindUserService(
                        new Shizuku.UserServiceArgs(new ComponentName(
                                "com.aacourier.app", RelayService.class.getName()))
                                .processNameSuffix("relay").version(1),
                        connection, true);
            } catch (Throwable ignored) {
            }
            connection = null;
        }
        relayService = null;
    }

    public static boolean portAlive(int port) {
        try (Socket s = new Socket()) {
            s.connect(new java.net.InetSocketAddress("127.0.0.1", port), 200);
            return true;
        } catch (Throwable t) {
            return false;
        }
    }
}
