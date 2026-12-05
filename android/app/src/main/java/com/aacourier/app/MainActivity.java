package com.aacourier.app;

import android.app.Activity;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.provider.Settings;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.text.InputType;
import android.view.Gravity;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

/**
 * AACourier 桥 App（v1 手动形态）。
 *
 * 用法（一次性设置 + 每次上车）：
 *  0. 一次性：① 按钮 → 系统引导开启 "AACourier 一键启动" 无障碍服务
 *     （仅观察 AA App 窗口）；首次还需在 AA 设置里解锁开发者模式
 *     （滚到底连点 "Version and permission info" 10 次 → 确认弹窗 OK）；
 *  1. 每次上车：点「① 一键启动」——自动点开 AA 设置的 ⋮ → Start head
 *     unit server（真机上该服务是前台服务，仅手机重启/AA 被杀后才需再点）；
 *  2. 手机加入车机 WiFi（或车机可路由网段）；
 *  3. 填车机 AirPlay 地址（RTSP 端口通常 7000）→ 「② 开始」；
 *  4. 首配：车机弹 PIN 码时在本 App 等待自动完成（SRP）——之后连接走
 *     pair-verify 快路径（配对状态已落盘）。
 *
 * 运行中状态经 bridgeStatus() 每秒轮询显示。详见仓库 docs/real-car.md。
 */
public class MainActivity extends Activity {

    static {
        System.loadLibrary("courier");
    }

    // static：JNI 符号绑 MainActivity——AaBridgeService 等同类复用
    public static native String startBridge(String aaAddr, String carAddr, String storagePath, int runSecs);
    public static native String bridgeStatus();
    public static native void stopBridge();
    /// mDNS 扫描（须工作线程调用）——返回 名字@ip:port 分号列表 / 空串 / ERR:…
    public static native String scanCars(String iface, int timeoutMs);

    private TextView statusView;
    private EditText carAddrField;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private boolean running = false;
    private final Runnable poller = new Runnable() {
        @Override
        public void run() {
            if (!running) return;
            try {
                String s = bridgeStatus();
                statusView.setText(s);
                // 终态自动复位运行旗（失败/收尾后允许直接再启动——
                // aahost 线程按 run_secs 自然结束，不等它清旗）
                if (s.contains("失败") || s.contains("收尾") || s.contains("结束")) {
                    running = false;
                    statusView.append("\n（已复位——可再点「开始」）");
                }
            } catch (Throwable t) {
                statusView.setText("状态查询失败: " + t);
            }
            handler.postDelayed(this, 1000);
        }
    };

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        // 通知权限（API 33+——开机就绪通知需要）
        if (android.os.Build.VERSION.SDK_INT >= 33) {
            try {
                requestPermissions(new String[]{"android.permission.POST_NOTIFICATIONS"}, 1);
            } catch (Throwable ignored) {
            }
        }

        // 载入上次配置（自动启动链需要）
        android.content.SharedPreferences prefs =
                getSharedPreferences("aacourier", MODE_PRIVATE);
        String savedCar = prefs.getString("car", "");
        String savedAa = prefs.getString("aaaddr", "");

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        int pad = (int) (16 * getResources().getDisplayMetrics().density);
        root.setPadding(pad, pad, pad, pad);

        TextView title = new TextView(this);
        title.setText("AACourier — AA → CarPlay 信使");
        title.setTextSize(20);
        title.setPadding(0, 0, 0, pad);
        root.addView(title);

        final EditText carAddr = new EditText(this);
        carAddrField = carAddr;
        if (savedCar != null && !savedCar.isEmpty()) {
            carAddr.setText(savedCar);
        }
        carAddr.setHint("车机 AirPlay 地址（如 192.168.1.20:7000）");
        carAddr.setInputType(InputType.TYPE_CLASS_TEXT);
        carAddr.setSingleLine();
        root.addView(carAddr);

        // 盒形态（方案B）：courier 装在盒子上，AA 源 = 手机（同一 WiFi 内的
        // 手机 IP:5277）。留空 = 手机形态（本机 AA App，走中继/直连决策）。
        final EditText aaAddrField = new EditText(this);
        if (savedAa != null && !savedAa.isEmpty()) {
            aaAddrField.setText(savedAa);
        }
        aaAddrField.setHint("AA 源地址（盒形态填手机 IP:5277，本机形态留空）");
        aaAddrField.setInputType(InputType.TYPE_CLASS_TEXT);
        aaAddrField.setSingleLine();
        root.addView(aaAddrField);

        // W2-lite：车机 WiFi 自动入网（SSID/PSK 配一次——真车凭据通常固定；
        // BLE 协商 0x5703 全自动形态见 docs/wireless-protocol.md W1 待办）
        final EditText ssid = new EditText(this);
        ssid.setHint("车机 WiFi SSID（可选——配置后进范围自动连）");
        ssid.setSingleLine();
        root.addView(ssid);
        final EditText psk = new EditText(this);
        psk.setHint("车机 WiFi 密码");
        psk.setSingleLine();
        psk.setInputType(android.text.InputType.TYPE_CLASS_TEXT
                | android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD);
        root.addView(psk);
        Button suggestWifi = new Button(this);
        suggestWifi.setText("申请自动入网（一次授权后进范围自动连）");
        suggestWifi.setOnClickListener(v -> suggestWifi(ssid.getText().toString().trim(),
                psk.getText().toString()));
        root.addView(suggestWifi);

        // 无感触发（上车即自动）：选车机蓝牙——手机与车机 BT 自动回连时
        // 拉起 courier（ACL_CONNECTED 官方豁免前台服务；BT 比 WiFi 早，
        // 正好预热 AA server，随后 WiFi 回调接桥）
        Button pickBt = new Button(this);
        pickBt.setText("选择车机蓝牙（上车自动触发——推荐）");
        pickBt.setOnClickListener(v -> pickCarBluetooth());
        root.addView(pickBt);

        Button scan = new Button(this);
        scan.setText("扫描车机（mDNS 自动发现——连上车 WiFi 后用）");
        scan.setOnClickListener(v -> scanCars());
        root.addView(scan);

        Button openAa = new Button(this);
        openAa.setText("① 一键启动 AA head unit server（自动点菜单）");
        openAa.setOnClickListener(v -> ensureAaServer());
        root.addView(openAa);

        Button start = new Button(this);
        start.setId(999);
        start.setText("② 开始（信件 + 视频 + 音频 + 触摸回传，600 秒）");
        start.setOnClickListener(v -> {
            if (running) {
                statusView.setText("已在运行——先等收尾或退出 App");
                return;
            }
            String car = carAddr.getText().toString().trim()
                    .replace('\uFF1A', ':').replace('\uFF0C', ',').replace(" ", "");
            if (car.isEmpty()) {
                statusView.setText("先填车机地址");
                return;
            }
            // 立即持久化（探测失败/重启不丢——开机自动链也靠它）
            try {
                getSharedPreferences("aacourier", MODE_PRIVATE)
                        .edit().putString("car", car).apply();
            } catch (Throwable ignored) {
            }
            // 盒形态：AA 源地址（远程手机 IP）——持久化并传给桥服务
            String aaRemote = aaAddrField.getText().toString().trim()
                    .replace('\uFF1A', ':').replace(" ", "");
            if (!aaRemote.isEmpty() && !aaRemote.contains(":")) {
                aaRemote = aaRemote + ":5277";
            }
            try {
                getSharedPreferences("aacourier", MODE_PRIVATE)
                        .edit().putString("aaaddr", aaRemote).apply();
            } catch (Throwable ignored) {
            }
            // 地址为空/无端口 → 先自动扫一轮 mDNS（发现即填入）
            if (!car.contains(":")) {
                statusView.setText("车机地址为空——自动 mDNS 扫描…");
                scanCars();
                return;
            }
            // 直接起桥——探测交给桥服务（probe 会占 AA server 单连接槽
            // 且 18.1 uid 墙下恒 fail——全部去 probe 化）
            try {
                startForegroundService(new Intent(MainActivity.this, AaBridgeService.class)
                        .putExtra(AaBridgeService.EXTRA_CAR, car)
                        .putExtra(AaBridgeService.EXTRA_AA, aaRemote)
                        .putExtra(AaBridgeService.EXTRA_RUN_SECS, 3600));
                AaWatcherService.start(MainActivity.this);
                statusView.setText("桥已在后台服务启动 ✓——可锁屏/切走（通知栏看状态与停止）");
            } catch (Throwable t) {
                statusView.setText("后台服务启动失败: " + t);
            }
        });
        root.addView(start);

                statusView = new TextView(this);
        statusView.setText("未启动");
        statusView.setPadding(0, pad, 0, 0);
        statusView.setGravity(Gravity.TOP);
        ScrollView scroll = new ScrollView(this);
        scroll.addView(statusView);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.MATCH_PARENT);
        root.addView(scroll, lp);

        // Shizuku binder 注册（收 binder 后 API 可用——pingBinder 等）
        // 盒子上无 Shizuku——异常吞掉（盒形态不走这路径）
        try {
            ShizukuRelay.init(this);
        } catch (Throwable ignored) {
        }

        setContentView(root);

        // 开机自动链入口（BootService 的通知/直启带 autostart）：
        // 一键启动 server → 成功且已配车机 → 自动开始桥接
        if (getIntent().getBooleanExtra("autostart", false)) {
            statusView.setText("开机自动链启动中…");
            new Thread(() -> {
                for (int i = 0; i < 20 && !probeAaServer(); i++) {
                    // 触发一键启动（无障碍自动化）
                    runOnUiThread(this::ensureAaServer);
                    try { Thread.sleep(4000); } catch (InterruptedException e) { return; }
                }
                if (probeAaServer()) {
                    String car = getSharedPreferences("aacourier", MODE_PRIVATE)
                            .getString("car", "");
                    if (car != null && car.contains(":")) {
                        runOnUiThread(() -> {
                            statusView.setText("AA server 已启动 ✓（开机自动）——后台服务自动开始…");
                            startForegroundService(new Intent(MainActivity.this, AaBridgeService.class)
                                    .putExtra(AaBridgeService.EXTRA_CAR, car)
                                    .putExtra(AaBridgeService.EXTRA_RUN_SECS, 3600));
                            finish(); // 零可见收尾：桥在服务里跑
                        });
                    } else {
                        runOnUiThread(() -> statusView.setText("AA server 已启动 ✓（开机自动）——车机地址未配置，进 App 配一次"));
                    }
                } else {
                    runOnUiThread(() -> statusView.setText("开机自动未成（无障碍授权/AA 状态）——手动点①②"));
                }
            }).start();
        }
    }

    /// 一键启动 AA head unit server——**零网络探测**（AA server 单连接槽：
    /// probe 占槽且与真连接赛跑，真机实证。状态只信无障碍自动化的结果——
    /// 菜单显示 Stop = 已在跑；lastActionAt = 本轮出结果时刻）。
    private void ensureAaServer() {
        new Thread(() -> {
            if (!isAccessibilityEnabled(this)) {
                runOnUiThread(() -> {
                    try {
                        startActivity(new Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS));
                    } catch (Throwable ignored) {
                    }
                    statusView.setText("首次使用：请在系统无障碍设置里找到「AACourier 一键启动」并启用，然后回到本页再点「①」");
                });
                return;
            }
            long since = System.currentTimeMillis();
            AaAutoService.armed = true;
            runOnUiThread(() -> {
                try {
                    startActivity(new Intent("com.google.android.projection.gearhead.SETTINGS"));
                    statusView.setText("正在自动启动 head unit server…（无障碍驱动中）");
                } catch (Throwable t) {
                    AaAutoService.armed = false;
                    statusView.setText("AA 设置打开失败: " + t);
                }
            });
            // 等本轮自动化出结果（lastActionAt > since，最多 20s）
            for (int i = 0; i < 20; i++) {
                try { Thread.sleep(1000); } catch (InterruptedException ignored) { return; }
                if (AaAutoService.lastActionAt > since) {
                    String last = AaAutoService.lastAction;
                    boolean ok = last.contains("已点击") || last.contains("已运行");
                    runOnUiThread(() -> {
                        statusView.setText(ok
                                ? "AA server 处理完成: " + last + "——点「② 开始」"
                                : "自动化未确认（" + last + "）——手动看 AA 设置 ⋮ 菜单");
                        startActivity(new Intent(MainActivity.this, MainActivity.class)
                                .addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT));
                    });
                    return;
                }
            }
            AaAutoService.armed = false;
            runOnUiThread(() -> statusView.setText("自动启动超时——请手动点开 AA 设置的 ⋮ 菜单 Start head unit server"));
        }).start();
    }

    /// AA head unit server 探测——**协议级**（裸 TCP connect 会楔死服务器
    /// 的单连接槽：被当成"车机连上"后永不再 accept——真机实证）。
    /// 发 VERSION_REQUEST 读到应答即活；干净关闭释放槽位（实证两轮可连）。
    public static boolean probeAaServer() {
        try (java.net.Socket s = new java.net.Socket()) {
            s.setSoTimeout(600);
            s.connect(new java.net.InetSocketAddress("127.0.0.1", 5277), 600);
            // VERSION_REQUEST 帧——对齐 aahost wire::build_bulk_frame(ch0, 0)：
            // [ch=0][flags=0|BULK(3)=0x03][len BE16=6][0001(major1) 0007(minor7)]
            byte[] frame = {0x00, 0x03, 0x00, 0x06, 0x00, 0x01, 0x00, 0x01, 0x00, 0x07};
            s.getOutputStream().write(frame);
            s.getOutputStream().flush();
            return s.getInputStream().read() >= 0; // 任意应答字节即活
        } catch (Throwable t) {
            return false;
        }
    }

    /// 本 App 的无障碍服务是否已在系统设置里启用。
    private static boolean isAccessibilityEnabled(Context ctx) {
        String enabled = Settings.Secure.getString(ctx.getContentResolver(),
                Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES);
        ComponentName cn = new ComponentName(ctx, AaAutoService.class);
        return enabled != null && (enabled.contains(cn.flattenToString())
                || enabled.contains(cn.flattenToShortString()));
    }

    /// mDNS 扫描：持组播锁 → 工作线程调 Rust scanCars（wlan0，5s）→
    /// 单结果直填地址；多结果列状态（暂手选）；ERR 回退手填。
    private void scanCars() {
        statusView.setText("mDNS 扫描中（wlan0，5 秒）…");
        new Thread(() -> {
            android.net.wifi.WifiManager wm = (android.net.wifi.WifiManager)
                    getApplicationContext().getSystemService(WIFI_SERVICE);
            android.net.wifi.WifiManager.MulticastLock lock = null;
            try {
                if (wm != null) {
                    lock = wm.createMulticastLock("aacourier-mdns");
                    lock.acquire();
                }
                final String out = scanCars("wlan0", 5000);
                runOnUiThread(() -> {
                    if (out == null || out.isEmpty()) {
                        statusView.setText("未发现车机（确认已连上车 WiFi；或手填 ip:7000）");
                    } else if (out.startsWith("ERR:")) {
                        statusView.setText("扫描失败 " + out + "（回退手填 ip:7000）");
                    } else {
                        String[] cars = out.split(";");
                        if (cars.length == 1) {
                            String addr = cars[0].substring(cars[0].indexOf('@') + 1);
                            carAddrField.setText(addr);
                            statusView.setText("发现车机: " + cars[0] + "（已填入）");
                        } else {
                            statusView.setText("发现多台: " + out.replace(";", "\n  ")
                                    + "（填入第一台，其余手选）");
                            String addr = cars[0].substring(cars[0].indexOf('@') + 1);
                            carAddrField.setText(addr);
                        }
                    }
                });
            } catch (Throwable t) {
                runOnUiThread(() -> statusView.setText("扫描异常: " + t));
            } finally {
                if (lock != null) {
                    lock.release();
                }
            }
        }).start();
    }

    /// WifiNetworkSuggestion（API 29+）：SSID/PSK 建议给系统——用户一次
    /// 授权后，进车机 WiFi 范围系统自动连（无需每次手动入网设置）。
    private void suggestWifi(String ssid, String psk) {
        if (ssid.isEmpty()) {
            statusView.setText("先填车机 WiFi SSID（不知道就看车机 WiFi 设置页）");
            return;
        }
        if (android.os.Build.VERSION.SDK_INT < 29) {
            statusView.setText("系统版本低于 Android 10——不支持建议式入网，请手动连车 WiFi");
            return;
        }
        try {
            android.net.wifi.WifiNetworkSuggestion.Builder b =
                    new android.net.wifi.WifiNetworkSuggestion.Builder()
                            .setSsid(ssid);
            if (!psk.isEmpty()) {
                b.setWpa2Passphrase(psk);
            }
            java.util.List<android.net.wifi.WifiNetworkSuggestion> list =
                    java.util.Collections.singletonList(b.build());
            android.net.wifi.WifiManager wm = (android.net.wifi.WifiManager)
                    getApplicationContext().getSystemService(WIFI_SERVICE);
            int res = wm.addNetworkSuggestions(list);
            if (res == android.net.wifi.WifiManager.STATUS_NETWORK_SUGGESTIONS_SUCCESS) {
                statusView.setText("已提交入网建议 ✓——留意系统通知/弹窗点一次允许（此后进范围自动连，"
                        + "车机 WiFi 通常 SSID/PSK 固定）");
            } else {
                statusView.setText("入网建议提交失败: " + res
                        + "（重试或手动连车 WiFi——系统设置里本 App 的建议可管理）");
            }
        } catch (Throwable t) {
            statusView.setText("入网建议异常: " + t + "（回退手动连车 WiFi）");
        }
    }

    /// 选车机蓝牙：请求 BLUETOOTH_CONNECT → 列已配对设备 → 存 MAC。
    private void pickCarBluetooth() {
        if (android.os.Build.VERSION.SDK_INT >= 31) {
            if (checkSelfPermission("android.permission.BLUETOOTH_CONNECT")
                    != android.content.pm.PackageManager.PERMISSION_GRANTED) {
                requestPermissions(new String[]{"android.permission.BLUETOOTH_CONNECT"}, 2);
                statusView.setText("请先允许「附近的设备」权限，再点一次选择车机蓝牙");
                return;
            }
        }
        try {
            android.bluetooth.BluetoothAdapter ba =
                    android.bluetooth.BluetoothAdapter.getDefaultAdapter();
            java.util.Set<android.bluetooth.BluetoothDevice> bonded = ba.getBondedDevices();
            if (bonded == null || bonded.isEmpty()) {
                // 无已配对设备：仍给测试触发（配对前可验证链路）+ 引导
                new android.app.AlertDialog.Builder(this)
                        .setTitle("暂无已配对蓝牙")
                        .setMessage("先在系统蓝牙设置里与车机配对（通常已配过——车机电话/音频），"
                                + "再回来这里选择它作为触发源。现在可先测试触发链路。")
                        .setNeutralButton("测试触发", (dlg, which) -> {
                            AaWatcherService.trigger(MainActivity.this);
                            statusView.setText("已模拟 BT 触发——看通知栏（预热 server + 待命）");
                        })
                        .setPositiveButton("好", null)
                        .show();
                return;
            }
            // 车机指纹：PBAP（电话本）+ HFP（免提）——手表/耳机无 PBAP。
            // 疑似车机排前 + 标注；选错不致命（WiFi 回调兜底，只晚几秒）。
            final java.util.List<android.bluetooth.BluetoothDevice> ordered =
                    new java.util.ArrayList<>(bonded);
            java.util.Collections.sort(ordered, (a, b) ->
                    Boolean.compare(!looksLikeCarKit(b), !looksLikeCarKit(a)));
            final String[] items = ordered.stream()
                    .map(d -> (looksLikeCarKit(d) ? "【疑似车机】" : "")
                            + d.getName() + "\n" + d.getAddress())
                    .toArray(String[]::new);
            new android.app.AlertDialog.Builder(this)
                    .setTitle("选择车机蓝牙（触发源）")
                    .setItems(items, (dlg, which) -> {
                        String picked = items[which];
                        String mac = picked.substring(picked.lastIndexOf("\n") + 1).trim();
                        getSharedPreferences("aacourier", MODE_PRIVATE)
                                .edit().putString("btmac", mac).apply();
                        statusView.setText("车机蓝牙已设: " + picked.replace("\n", " ")
                                + "\n（上车 BT 自动回连即全链自动——server 预热 + WiFi 回调接桥）");
                    })
                    .setNeutralButton("测试触发", (dlg, which) -> {
                        AaWatcherService.trigger(MainActivity.this);
                        statusView.setText("已模拟 BT 触发——看通知栏（预热 server + 待命）");
                    })
                    .show();
        } catch (Throwable t) {
            statusView.setText("蓝牙枚举失败: " + t);
        }
    }

    /// 车机判别指纹：含 PBAP（电话本访问——车机来电显要通讯录；手表/
    /// 耳机没有）即视为车机候选。
    private static boolean looksLikeCarKit(android.bluetooth.BluetoothDevice d) {
        try {
            android.os.ParcelUuid[] uuids = d.getUuids();
            if (uuids == null) {
                return false;
            }
            boolean pbap = false;
            for (android.os.ParcelUuid u : uuids) {
                String s = u.toString();
                if (s.startsWith("0000112f")) { // PBAP
                    pbap = true;
                }
            }
            return pbap;
        } catch (Throwable t) {
            return false;
        }
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        running = false;
        handler.removeCallbacks(poller);
        // 注意：不 stopBridge——桥的生命周期归 AaBridgeService（划掉 App
        // 不断流；通知栏「停止」收尾）
    }
}
