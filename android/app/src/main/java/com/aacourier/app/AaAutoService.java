package com.aacourier.app;

import android.accessibilityservice.AccessibilityService;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityNodeInfo;

import java.util.ArrayDeque;
import java.util.Deque;

/**
 * AA 设置页自动化（免 root 的 head unit server 一键启动）。
 *
 * 背景：AA 17.8 的 DeveloperHeadUnitNetworkService 未导出（无法从本 App
 * 直接 startService），菜单项 "Start head unit server" 即该服务的 UI 入口。
 * 本无障碍服务在 {@link #armed} 时驱动两步点击：⋮ 菜单 → 菜单项。
 *
 * 一次性开通：系统无障碍设置里启用 "AACourier"（MainActivity 引导跳转）。
 * 服务存活期：真机上该服务是前台服务——仅手机重启 / AA force-stop 后
 * 需再点一次「①」。
 */
public class AaAutoService extends AccessibilityService {

    /** 一键启动请求旗（MainActivity 置位；完成/超时自动清）。 */
    public static volatile boolean armed = false;
    /** 最近一次自动点击描述（状态展示/排障）。 */
    public static volatile String lastAction = "无";
    /** 最近一次出结果的时间戳（等待方判"本轮已完结"——AA server 单连接槽
     *  不容 probe，状态只信本服务的点击结果：菜单显示 Stop = 已在跑）。 */
    public static volatile long lastActionAt = 0;

    private static final long ARM_TIMEOUT_MS = 15000;
    private static final long MENU_TIMEOUT_MS = 5000;
    private volatile long armedAt = 0;
    private volatile long menuClickedAt = 0;

    @Override
    protected void onServiceConnected() {
        super.onServiceConnected();
        lastAction = "无障碍服务已连接";
    }

    @Override
    public void onAccessibilityEvent(AccessibilityEvent event) {
        if (!armed) {
            return;
        }
        long now = System.currentTimeMillis();
        if (armedAt == 0) {
            armedAt = now;
        }
        if (now - armedAt > ARM_TIMEOUT_MS) {
            disarm("超时未完成（页面状态异常？手动点一次 ⋮ 菜单）");
            return;
        }

        AccessibilityNodeInfo root = getRootInActiveWindow();
        if (root == null) {
            return;
        }

        // 步骤 ②：菜单已开 → 若显示 Stop 则服务器已在跑——**只检测不点击**
        // （点击 Stop 会把服务器关掉——真机实证的自杀 bug）；点 Start 才启
        if (menuClickedAt > 0 && now - menuClickedAt > 300) {
            if (findNodeMatching(root, "Stop head unit server", "停止 head unit server")) {
                disarm("server 已在运行（菜单显示 Stop）");
                return;
            }
            if (clickNodeMatching(root, true, "Start head unit server", "启动 head unit server")) {
                disarm("已点击 Start head unit server ✓");
                return;
            }
        }

        // 步骤 ①：点 ⋮ 溢出菜单（顶栏右上——按描述/文本/可点击图标兜底）
        if (menuClickedAt == 0 || now - menuClickedAt > 2500) {
            if (clickOverflowMenu(root)) {
                menuClickedAt = now;
                return;
            }
        }
    }

    @Override
    public void onInterrupt() {
    }

    private void disarm(String what) {
        armed = false;
        armedAt = 0;
        menuClickedAt = 0;
        lastAction = what;
        lastActionAt = System.currentTimeMillis();
    }

    /** 只找不点（Stop 检测——防把服务器点关）。 */
    private boolean findNodeMatching(AccessibilityNodeInfo root, String... patterns) {
        Deque<AccessibilityNodeInfo> stack = new ArrayDeque<>();
        stack.push(root);
        while (!stack.isEmpty()) {
            AccessibilityNodeInfo n = stack.pop();
            if (n == null) {
                continue;
            }
            CharSequence text = n.getText();
            CharSequence desc = n.getContentDescription();
            for (String p : patterns) {
                if (eq(text, p) || eq(desc, p)) {
                    return true;
                }
            }
            for (int i = 0; i < n.getChildCount(); i++) {
                AccessibilityNodeInfo c = n.getChild(i);
                if (c != null) {
                    stack.push(c);
                }
            }
        }
        return false;
    }

    /** 深度优先找文本/描述匹配的节点并点击（clickable 不满足则找可点击祖先）。 */
    private boolean clickNodeMatching(AccessibilityNodeInfo root, boolean exact, String... patterns) {
        Deque<AccessibilityNodeInfo> stack = new ArrayDeque<>();
        stack.push(root);
        while (!stack.isEmpty()) {
            AccessibilityNodeInfo n = stack.pop();
            if (n == null) {
                continue;
            }
            CharSequence text = n.getText();
            CharSequence desc = n.getContentDescription();
            for (String p : patterns) {
                boolean hit = exact
                        ? (eq(text, p) || eq(desc, p))
                        : (contains(text, p) || contains(desc, p));
                if (hit) {
                    if (performClick(n)) {
                        return true;
                    }
                }
            }
            for (int i = 0; i < n.getChildCount(); i++) {
                AccessibilityNodeInfo c = n.getChild(i);
                if (c != null) {
                    stack.push(c);
                }
            }
        }
        return false;
    }

    /** 点顶栏 ⋮：优先描述匹配（多语言），兜底可点击的 ImageButton。 */
    private boolean clickOverflowMenu(AccessibilityNodeInfo root) {
        if (clickNodeMatching(root, false, "更多选项", "More options", "更多")) {
            return true;
        }
        // 兜底：屏幕上部（y < 25%）的可点击 ImageButton/ImageView（⋮ 的形态）
        Deque<AccessibilityNodeInfo> stack = new ArrayDeque<>();
        stack.push(root);
        while (!stack.isEmpty()) {
            AccessibilityNodeInfo n = stack.pop();
            if (n == null) {
                continue;
            }
            CharSequence cls = n.getClassName();
            if (cls != null && n.isClickable() && n.isVisibleToUser()
                    && (cls.toString().contains("ImageButton") || cls.toString().contains("ImageView"))) {
                android.graphics.Rect r = new android.graphics.Rect();
                if (r.isEmpty() || true) {
                    n.getBoundsInScreen(r);
                    if (r.centerY() < 400 && r.width() > 0 && r.centerX() > 700) {
                        if (performClick(n)) {
                            lastAction = "已点 ⋮（兜底形态）";
                            return true;
                        }
                    }
                }
            }
            for (int i = 0; i < n.getChildCount(); i++) {
                AccessibilityNodeInfo c = n.getChild(i);
                if (c != null) {
                    stack.push(c);
                }
            }
        }
        return false;
    }

    private boolean performClick(AccessibilityNodeInfo node) {
        AccessibilityNodeInfo cur = node;
        for (int i = 0; i < 4 && cur != null; i++) {
            if (cur.isClickable() && cur.performAction(AccessibilityNodeInfo.ACTION_CLICK)) {
                lastAction = "已点击: " + firstNonEmpty(node.getText(), node.getContentDescription(), "?");
                lastActionAt = System.currentTimeMillis();
                return true;
            }
            cur = cur.getParent();
        }
        return false;
    }

    private static boolean eq(CharSequence a, String b) {
        return a != null && a.toString().trim().equals(b);
    }

    private static boolean contains(CharSequence a, String b) {
        return a != null && a.toString().contains(b);
    }

    private static CharSequence firstNonEmpty(CharSequence... xs) {
        for (CharSequence x : xs) {
            if (x != null && x.length() > 0) {
                return x;
            }
        }
        return "?";
    }
}
