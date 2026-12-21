package io.github.sqze4.yamusicfkc;

import android.app.Activity;
import android.os.Build;
import android.util.Log;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.inputmethod.InputMethodManager;

public final class SearchKeyboard {
    private static View findEditor(View view) {
        if (!view.isShown()) return null;
        if (view.onCheckIsTextEditor()) return view;
        if (view instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) view;
            for (int i = 0; i < group.getChildCount(); i++) {
                View editor = findEditor(group.getChildAt(i));
                if (editor != null) return editor;
            }
        }
        return null;
    }

    // Called after Slint has had a chance to establish its InputConnection.
    public static void retry(Activity activity) {
        activity.runOnUiThread(() -> {
            if (activity.isDestroyed() || activity.isFinishing() || !activity.hasWindowFocus()) return;
            View root = activity.getWindow().getDecorView();
            WindowInsets insets = root.getRootWindowInsets();
            if (Build.VERSION.SDK_INT >= 30 && insets != null && insets.isVisible(WindowInsets.Type.ime())) return;
            View editor = findEditor(root);
            if (editor == null || !editor.requestFocus()) {
                Log.w("SearchKeyboard", "No focusable input view");
                return;
            }
            InputMethodManager imm = activity.getSystemService(InputMethodManager.class);
            if (imm == null) return;
            if (!imm.isActive(editor)) imm.restartInput(editor);
            if (Build.VERSION.SDK_INT >= 30) {
                WindowInsetsController controller = editor.getWindowInsetsController();
                if (controller != null) {
                    controller.show(WindowInsets.Type.ime());
                    return;
                }
            }
            if (!imm.showSoftInput(editor, 0)) Log.w("SearchKeyboard", "IME request rejected");
        });
    }
}
