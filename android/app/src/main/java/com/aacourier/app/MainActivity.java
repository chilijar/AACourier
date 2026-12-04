package com.aacourier.app;

import android.app.Activity;
import android.content.Intent;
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
 *  1. 「打开 AA 设置」→ 滚到底连点 "Version and permission info" 10 次解锁
 *     开发者模式（有确认弹窗点 OK；已解锁则无反应）→ ⋮ 菜单 →
 *     "Start head unit server"（停在 AA 设置页——首连要求 AA 有可见窗口）；
 *  2. 手机加入车机 WiFi（或车机可路由网段）；
 *  3. 填车机 AirPlay 地址（RTSP 端口通常 7000）→ 「开始」；
 *  4. 首配：车机弹 PIN 码时在本 App 等待自动完成（SRP）——之后连接走
 *     pair-verify 快路径（配对状态已落盘）。
 *
 * 运行中状态经 bridgeStatus() 每秒轮询显示。详见仓库 docs/real-car.md。
 */
public class MainActivity extends Activity {

    static {
        System.loadLibrary("courier");
    }

    private native String startBridge(String aaAddr, String carAddr, String storagePath, int runSecs);
    private native String bridgeStatus();
    private native void stopBridge();

    private TextView statusView;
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
        carAddr.setHint("车机 AirPlay 地址（如 192.168.1.20:7000）");
        carAddr.setInputType(InputType.TYPE_CLASS_TEXT);
        carAddr.setSingleLine();
        root.addView(carAddr);

        Button openAa = new Button(this);
        openAa.setText("① 打开 AA 设置（解锁开发者模式 + Start head unit server）");
        openAa.setOnClickListener(v -> {
            try {
                startActivity(new Intent("com.google.android.projection.gearhead.SETTINGS"));
                statusView.setText("已打开 AA 设置——完成解锁与 Start head unit server 后回到本页（AA 设置页保持在前台或后台均可，勿划掉）");
            } catch (Throwable t) {
                statusView.setText("AA 设置打开失败: " + t);
            }
        });
        root.addView(openAa);

        Button start = new Button(this);
        start.setText("② 开始（信件 + 视频 + 音频 + 触摸回传，600 秒）");
        start.setOnClickListener(v -> {
            if (running) {
                statusView.setText("已在运行——先等收尾或退出 App");
                return;
            }
            String car = carAddr.getText().toString().trim();
            if (car.isEmpty()) {
                statusView.setText("先填车机地址");
                return;
            }
            String storage = getFilesDir().getAbsolutePath() + "/homekit.bin";
            String aa = "127.0.0.1:5277";
            try {
                String s = startBridge(aa, car, storage, 600);
                statusView.setText(s);
                running = true;
                handler.postDelayed(poller, 1000);
            } catch (Throwable t) {
                statusView.setText("启动失败: " + t);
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

        setContentView(root);
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        running = false;
        handler.removeCallbacks(poller);
        try {
            stopBridge();
        } catch (Throwable ignored) {
        }
    }
}
