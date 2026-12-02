// REQ-PAP-272 / DET-PAP-262: Windows native-host adapter. This module is
// intentionally independent of the still-missing Papyrus Windows shell (#640):
// that shell supplies its HWND, loopback origin/token, and forwards editor
// WebMessageReceived payloads here. No shell handshake means no advertised tool.
using Microsoft.Web.WebView2.Core;
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Net.Sockets;
using System.Text.Json;
using System.Threading.Tasks;

namespace Papyrus.Windows;

internal sealed class PapyrusWebsiteBrowser : IAsyncDisposable
{
    internal const int ProtocolVersion = 1;
    private const int Width = 1280;
    private const int Height = 900;
    private readonly IntPtr parentWindow;
    private readonly Uri serverOrigin;
    private readonly string bearerToken;
    private readonly HttpClient http = new();
    private readonly string hostId = Guid.NewGuid().ToString();
    private CoreWebView2Controller? controller;
    private CoreWebView2? webView;
    private string? userDataFolder;
    private JsonElement pendingRequest;
    private string? pendingRequestId;

    internal PapyrusWebsiteBrowser(IntPtr parentWindow, Uri serverOrigin, string bearerToken)
    {
        this.parentWindow = parentWindow;
        this.serverOrigin = serverOrigin;
        this.bearerToken = bearerToken;
    }

    internal string CapabilityScript =>
        $"window.__PAPYRUS_NATIVE_CAPABILITIES__=Object.assign(window.__PAPYRUS_NATIVE_CAPABILITIES__||{{}},{{websiteBrowser:{{version:1,host:'{hostId}'}}}});window.chrome.webview.postMessage({{type:'register'}});";

    internal async Task RegisterHostAsync()
    {
        using var request = new HttpRequestMessage(HttpMethod.Post,
            new Uri(serverOrigin, $"/api/website-browser-hosts/{hostId}"));
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", bearerToken);
        request.Content = new StringContent("{\"protocol_version\":1}");
        request.Content.Headers.ContentType = new MediaTypeHeaderValue("application/json");
        using var response = await http.SendAsync(request);
        response.EnsureSuccessStatusCode();
    }

    internal async Task HandleEditorMessageAsync(string json)
    {
        using var document = JsonDocument.Parse(json);
        var message = document.RootElement;
        if (message.GetProperty("type").GetString() == "register")
        {
            await RegisterHostAsync();
            return;
        }
        if (message.GetProperty("type").GetString() == "teardown")
        {
            await TearDownAsync();
            return;
        }
        var request = message.GetProperty("request").Clone();
        if (request.GetProperty("protocol_version").GetInt32() != ProtocolVersion)
            return;
        pendingRequest = request;
        pendingRequestId = request.GetProperty("request_id").GetString();
        var action = request.GetProperty("action");
        switch (action.GetProperty("action").GetString())
        {
            case "open":
                await OpenAsync(new Uri(action.GetProperty("url").GetString()!));
                break;
            case "inspect":
                await InspectAsync(action.GetProperty("position"));
                break;
            default:
                await FailAsync("invalid native website-browser request");
                break;
        }
    }

    private async Task EnsureWebViewAsync()
    {
        if (webView is not null) return;
        userDataFolder = Path.Combine(Path.GetTempPath(), $"Papyrus-WebView2-{Guid.NewGuid()}");
        var environment = await CoreWebView2Environment.CreateAsync(null, userDataFolder);
        var options = environment.CreateCoreWebView2ControllerOptions();
        options.IsInPrivateModeEnabled = true;
        controller = await environment.CreateCoreWebView2ControllerAsync(parentWindow, options);
        controller.Bounds = new System.Drawing.Rectangle(0, 0, Width, Height);
        controller.IsVisible = false;
        webView = controller.CoreWebView2;
        webView.Settings.AreDefaultContextMenusEnabled = false;
        webView.Settings.AreDevToolsEnabled = false;
        webView.Settings.AreBrowserAcceleratorKeysEnabled = false;
        webView.Settings.IsStatusBarEnabled = false;
        webView.Settings.IsPasswordAutosaveEnabled = false;
        webView.Settings.IsGeneralAutofillEnabled = false;
        webView.Settings.AreHostObjectsAllowed = false;
        webView.NewWindowRequested += (_, args) => args.Handled = true;
        webView.DownloadStarting += (_, args) => { args.Cancel = true; args.Handled = true; };
        webView.PermissionRequested += (_, args) => args.State = CoreWebView2PermissionState.Deny;
        webView.BasicAuthenticationRequested += (_, args) => args.Cancel = true;
        webView.ClientCertificateRequested += (_, args) => args.Handled = true;
        webView.AddWebResourceRequestedFilter("*", CoreWebView2WebResourceContext.All);
        webView.WebResourceRequested += ValidateResource;
        webView.NavigationStarting += ValidateNavigation;
        webView.NavigationCompleted += async (_, args) =>
        {
            if (!args.IsSuccess) await FailAsync($"website navigation failed: {args.WebErrorStatus}");
            else await CaptureAsync();
        };
    }

    private async void ValidateNavigation(object? sender, CoreWebView2NavigationStartingEventArgs args)
    {
        var deferral = args.GetDeferral();
        try { args.Cancel = !await IsPublicHttpsAsync(new Uri(args.Uri)); }
        catch { args.Cancel = true; }
        finally { deferral.Complete(); }
    }

    private async void ValidateResource(object? sender, CoreWebView2WebResourceRequestedEventArgs args)
    {
        var deferral = args.GetDeferral();
        try
        {
            if (!await IsPublicHttpsAsync(new Uri(args.Request.Uri)))
                args.Response = webView!.Environment.CreateWebResourceResponse(Stream.Null, 403, "Blocked", "Cache-Control: no-store");
        }
        catch
        {
            args.Response = webView!.Environment.CreateWebResourceResponse(Stream.Null, 403, "Blocked", "Cache-Control: no-store");
        }
        finally { deferral.Complete(); }
    }

    private async Task OpenAsync(Uri url)
    {
        if (!await IsPublicHttpsAsync(url)) { await FailAsync("website destination is not public HTTPS"); return; }
        await DisposeControllerAsync();
        await EnsureWebViewAsync();
        webView!.Navigate(url.AbsoluteUri);
    }

    private async Task InspectAsync(JsonElement position)
    {
        if (webView is null) { await FailAsync("open_website must succeed before inspect_website"); return; }
        string expression = position.ValueKind switch
        {
            JsonValueKind.String when position.GetString() == "start" => "0",
            JsonValueKind.String when position.GetString() == "end" => "Math.max(0,document.documentElement.scrollHeight-innerHeight)",
            JsonValueKind.Number when position.GetDouble() is >= 0 and <= 1 =>
                $"Math.max(0,document.documentElement.scrollHeight-innerHeight)*{position.GetDouble():R}",
            _ => throw new InvalidDataException("invalid website position"),
        };
        await webView.ExecuteScriptAsync($"scrollTo(0,{expression})");
        await Task.Delay(200);
        await CaptureAsync();
    }

    private async Task CaptureAsync()
    {
        if (webView is null || pendingRequestId is null) return;
        using var pixels = new MemoryStream();
        await webView.CapturePreviewAsync(CoreWebView2CapturePreviewImageFormat.Png, pixels);
        if (pixels.Length > 4 * 1024 * 1024) { await FailAsync("website screenshot exceeds 4 MiB"); return; }
        using var metricsDocument = JsonDocument.Parse(await webView.ExecuteScriptAsync(
            "JSON.stringify({title:String(document.title||''),height:Math.max(innerHeight,document.documentElement.scrollHeight),y:Math.max(0,Math.round(scrollY))})"));
        var metricsJson = metricsDocument.RootElement.GetString()!;
        using var metricsParsed = JsonDocument.Parse(metricsJson);
        var metrics = metricsParsed.RootElement;
        var fields = new Dictionary<string, string>
        {
            ["final_url"] = webView.Source,
            ["title"] = metrics.GetProperty("title").GetString()![..Math.Min(512, metrics.GetProperty("title").GetString()!.Length)],
            ["viewport_width"] = Width.ToString(), ["viewport_height"] = Height.ToString(),
            ["document_height"] = Math.Max(Height, metrics.GetProperty("height").GetInt32()).ToString(),
            ["scroll_y"] = Math.Max(0, metrics.GetProperty("y").GetInt32()).ToString(),
        };
        await PostResultAsync(fields, pixels.ToArray());
        pendingRequestId = null;
    }

    private async Task FailAsync(string message)
    {
        if (pendingRequestId is null) return;
        await PostResultAsync(new() { ["error"] = message[..Math.Min(1024, message.Length)] }, null);
        pendingRequestId = null;
    }

    private async Task PostResultAsync(Dictionary<string, string> fields, byte[]? capture)
    {
        var documentId = pendingRequest.GetProperty("document_id").GetString();
        using var content = new MultipartFormDataContent();
        content.Add(new StringContent(pendingRequestId!), "request_id");
        foreach (var field in fields) content.Add(new StringContent(field.Value), field.Key);
        if (capture is not null)
        {
            var image = new ByteArrayContent(capture);
            image.Headers.ContentType = new MediaTypeHeaderValue("image/png");
            content.Add(image, "capture", "capture.png");
        }
        using var request = new HttpRequestMessage(HttpMethod.Post,
            new Uri(serverOrigin, $"/api/documents/{documentId}/website-browser-results/{pendingRequestId}"));
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", bearerToken);
        request.Content = content;
        using var response = await http.SendAsync(request);
        response.EnsureSuccessStatusCode();
    }

    private static async Task<bool> IsPublicHttpsAsync(Uri uri)
    {
        if (uri.Scheme != Uri.UriSchemeHttps || !uri.IsDefaultPort || !string.IsNullOrEmpty(uri.UserInfo)) return false;
        var addresses = await Dns.GetHostAddressesAsync(uri.DnsSafeHost);
        return addresses.Length > 0 && addresses.All(IsPublicAddress);
    }

    private static bool IsPublicAddress(IPAddress address)
    {
        if (address.IsIPv4MappedToIPv6) address = address.MapToIPv4();
        if (address.AddressFamily == AddressFamily.InterNetwork)
        {
            var b = address.GetAddressBytes();
            return !(b[0] is 0 or 10 or 127 or >= 224
                || b[0] == 100 && b[1] is >= 64 and <= 127
                || b[0] == 169 && b[1] == 254
                || b[0] == 172 && b[1] is >= 16 and <= 31
                || b[0] == 192 && b[1] == 168
                || b[0] == 192 && b[1] == 0 && b[2] is 0 or 2
                || b[0] == 198 && b[1] is 18 or 19
                || b[0] == 198 && b[1] == 51 && b[2] == 100
                || b[0] == 203 && b[1] == 0 && b[2] == 113);
        }
        var v = address.GetAddressBytes();
        return address.AddressFamily == AddressFamily.InterNetworkV6
            && !address.Equals(IPAddress.IPv6Any) && !address.Equals(IPAddress.IPv6Loopback)
            && !address.IsIPv6LinkLocal && !address.IsIPv6Multicast
            && (v[0] & 0xfe) != 0xfc
            && !(v[0] == 0x20 && v[1] == 0x01 && v[2] == 0x0d && v[3] == 0xb8);
    }

    private async Task DisposeControllerAsync()
    {
        webView = null;
        controller?.Close();
        controller = null;
        if (userDataFolder is not null && Directory.Exists(userDataFolder))
        {
            try { Directory.Delete(userDataFolder, true); } catch (IOException) { }
            userDataFolder = null;
        }
        await Task.CompletedTask;
    }

    private async Task TearDownAsync() { pendingRequestId = null; await DisposeControllerAsync(); }
    public async ValueTask DisposeAsync() { await TearDownAsync(); http.Dispose(); }
}
