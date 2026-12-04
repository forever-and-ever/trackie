package org.chromium.support_lib_boundary;

import android.webkit.WebView;
import java.lang.reflect.InvocationHandler;

/**
 * The one member Lens calls of the WebView's AndroidX boundary. The WebView resolves a call by
 * this interface's name and the method's signature, so both must match its own exactly.
 */
public interface WebViewProviderFactoryBoundaryInterface {
    InvocationHandler createWebView(WebView webview);
}
