package moe.eternalist.trackie;

import android.content.Context;
import android.graphics.Bitmap;
import android.os.Handler;
import android.os.Looper;
import android.webkit.CookieManager;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebStorage;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Method;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.Callable;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import org.chromium.support_lib_boundary.WebViewProviderBoundaryInterface;
import org.chromium.support_lib_boundary.WebViewProviderFactoryBoundaryInterface;

/**
 * An offscreen WebView that a native worker drives. Only the main thread may touch the view,
 * so every call blocks the worker until the main thread has answered or its time has run out.
 */
public final class Lens {
    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    /** The viewport a document is laid out in: a phone held upright. */
    private static final int WIDTH = 1080;
    private static final int HEIGHT = 2340;

    private final WebView view;
    /** Released when the next main-frame document starts; replaced by every navigation. */
    private volatile CountDownLatch started = new CountDownLatch(0);
    /** Why the current document could not load, once it could not. */
    private volatile String fault;

    private Lens(WebView view) {
        this.view = view;
    }

    /** A view on an empty profile that presents itself as the Chrome it is, not as a WebView. */
    public static Lens open(final Context context, long timeoutMs) throws Exception {
        return onMain(() -> {
            CookieManager.getInstance().removeAllCookies(null);
            WebStorage.getInstance().deleteAllData();
            WebView view = new WebView(context);
            WebSettings settings = view.getSettings();
            settings.setJavaScriptEnabled(true);
            settings.setDomStorageEnabled(true);
            settings.setUserAgentString(
                settings.getUserAgentString().replace("; wv", "").replace(" Version/4.0", ""));
            view.layout(0, 0, WIDTH, HEIGHT);
            Lens lens = new Lens(view);
            view.setWebViewClient(lens.new Client());
            return lens;
        }, timeoutMs);
    }

    /**
     * Runs {@code script} at the start of every later document, before the page's own scripts,
     * through the boundary the WebView exposes to AndroidX: the platform API has no such call.
     */
    public void prelude(final String script, long timeoutMs) throws Exception {
        onMain(() -> {
            InvocationHandler factory = (InvocationHandler) Class
                .forName(
                    "org.chromium.support_lib_glue.SupportLibReflectionUtil",
                    false,
                    WebView.getWebViewClassLoader())
                .getDeclaredMethod("createWebViewProviderFactory")
                .invoke(null);
            InvocationHandler provider = (InvocationHandler) invoke(
                factory,
                WebViewProviderFactoryBoundaryInterface.class
                    .getMethod("createWebView", WebView.class),
                view);
            invoke(
                provider,
                WebViewProviderBoundaryInterface.class
                    .getMethod("addDocumentStartJavaScript", String.class, String[].class),
                script,
                new String[] {"*"});
            return null;
        }, timeoutMs);
    }

    /** Returns once the document at {@code address} has started to replace the current one. */
    public void navigate(final String address, long timeoutMs) throws Exception {
        CountDownLatch next = new CountDownLatch(1);
        started = next;
        onMain(() -> {
            view.loadUrl(address);
            return null;
        }, timeoutMs);
        if (!next.await(timeoutMs, TimeUnit.MILLISECONDS)) {
            throw new TimeoutException("the page did not open in time");
        }
        refuse();
    }

    /** The JSON value of {@code expression} in the current document. */
    public String evaluate(final String expression, long timeoutMs) throws Exception {
        refuse();
        ArrayBlockingQueue<String> answer = new ArrayBlockingQueue<>(1);
        onMain(() -> {
            view.evaluateJavascript(expression, answer::offer);
            return null;
        }, timeoutMs);
        String value = answer.poll(timeoutMs, TimeUnit.MILLISECONDS);
        if (value == null) {
            throw new TimeoutException("the page did not answer in time");
        }
        return value;
    }

    public void close(long timeoutMs) throws Exception {
        onMain(() -> {
            view.stopLoading();
            view.destroy();
            return null;
        }, timeoutMs);
    }

    private void refuse() throws Exception {
        String failed = fault;
        if (failed != null) {
            throw new Exception("the browser could not open the page: " + failed);
        }
    }

    private final class Client extends WebViewClient {
        @Override
        public void onPageStarted(WebView view, String url, Bitmap favicon) {
            fault = null;
            started.countDown();
        }

        @Override
        public void onReceivedError(
            WebView view, WebResourceRequest request, WebResourceError error
        ) {
            if (request.isForMainFrame()) {
                fault = error.getDescription().toString();
                started.countDown();
            }
        }
    }

    private static Object invoke(InvocationHandler handler, Method method, Object... arguments)
        throws Exception {
        try {
            return handler.invoke(null, method, arguments);
        } catch (Exception failure) {
            throw failure;
        } catch (Throwable failure) {
            throw new Exception(failure);
        }
    }

    private static <T> T onMain(Callable<T> work, long timeoutMs) throws Exception {
        FutureTask<T> task = new FutureTask<>(work);
        if (!MAIN.post(task)) {
            throw new IllegalStateException("the main thread has quit");
        }
        try {
            return task.get(timeoutMs, TimeUnit.MILLISECONDS);
        } catch (ExecutionException failure) {
            Throwable cause = failure.getCause();
            throw cause instanceof Exception ? (Exception) cause : failure;
        } catch (TimeoutException late) {
            task.cancel(false);
            throw new TimeoutException("the main thread did not answer in time");
        }
    }
}
