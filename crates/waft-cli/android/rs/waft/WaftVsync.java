package rs.waft;

import android.view.Choreographer;

/**
 * Waft's frame callback: each refresh of the display, told to the app's native code from the main
 * thread's {@link Choreographer}, as Flutter's {@code VsyncWaiter} does. The app draws on a thread
 * of its own, and the choreographer is the main thread's all the same: a touch's moves reach the
 * activity's input queue from its input callbacks, which it runs before its frame callbacks, so the
 * app hears a refresh once that refresh's touches are there to read.
 *
 * <p>A frame callback is called once, so this is posted again while the native code answers that it
 * wants the next refresh. Once it does not, nothing wakes until the native code asks again ({@link
 * #post}). There is one for the process, whichever activities the app has. waft-cli compiles this
 * class into every Android app.
 */
final class WaftVsync implements Choreographer.FrameCallback {
    private static final WaftVsync CALLBACK = new WaftVsync();

    private WaftVsync() {}

    /**
     * Asks for the display's next refresh, on the main thread, for the app's native code, which
     * never asks while it is asked for already.
     */
    static void post() {
        Choreographer.getInstance().postFrameCallback(CALLBACK);
    }

    @Override
    public void doFrame(long frameTimeNanos) {
        if (onVsync(frameTimeNanos)) {
            post();
        }
    }

    /**
     * Hands a refresh to the app's native code, which registered it: when its vsync occurred, on
     * {@link System#nanoTime}'s clock. Answers whether the native code wants the next one.
     */
    private static native boolean onVsync(long frameTimeNanos);
}
