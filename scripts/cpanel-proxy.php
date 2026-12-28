<?php
declare(strict_types=1);

// Reverse proxy bridge for cPanel Shared Hosting (LiteSpeed / Apache) -> local Rust binary
$appDir = __DIR__;
$port = 38080;

$envFile = $appDir . '/.env';
if (is_readable($envFile)) {
    $lines = file($envFile, FILE_IGNORE_NEW_LINES | FILE_SKIP_EMPTY_LINES);
    if (is_array($lines)) {
        foreach ($lines as $line) {
            $line = trim($line);
            if ($line === '' || $line[0] === '#') {
                continue;
            }
            if (strpos($line, 'SELVY_BIND=') === 0) {
                $val = trim(substr($line, strlen('SELVY_BIND=')));
                $parts = explode(':', $val);
                $p = (int) end($parts);
                if ($p > 0 && $p < 65536) {
                    $port = $p;
                }
            }
        }
    }
}

$uri = $_SERVER['REQUEST_URI'] ?? '/';
if ($uri === '/index.php' || strpos($uri, '/index.php?') === 0) {
    $uri = '/' . ltrim(substr($uri, strlen('/index.php')), '/');
    if ($uri === '') {
        $uri = '/';
    }
}
$targetUrl = 'http://127.0.0.1:' . $port . $uri;

$method = $_SERVER['REQUEST_METHOD'] ?? 'GET';
$rawBody = file_get_contents('php://input');
if ($rawBody === false) {
    $rawBody = '';
}

$isHttps = (!empty($_SERVER['HTTPS']) && $_SERVER['HTTPS'] !== 'off')
    || (isset($_SERVER['HTTP_X_FORWARDED_PROTO']) && $_SERVER['HTTP_X_FORWARDED_PROTO'] === 'https')
    || (isset($_SERVER['SERVER_PORT']) && (int) $_SERVER['SERVER_PORT'] === 443);

$reqHeaders = [];
$forwardList = [
    'HTTP_COOKIE' => 'Cookie',
    'CONTENT_TYPE' => 'Content-Type',
    'HTTP_ACCEPT' => 'Accept',
    'HTTP_ACCEPT_LANGUAGE' => 'Accept-Language',
    'HTTP_USER_AGENT' => 'User-Agent',
    'HTTP_REFERER' => 'Referer',
    'HTTP_ORIGIN' => 'Origin',
    'HTTP_X_CSRF_TOKEN' => 'X-CSRF-Token',
    'HTTP_X_REQUESTED_WITH' => 'X-Requested-With',
    'HTTP_AUTHORIZATION' => 'Authorization',
];
foreach ($forwardList as $serverKey => $headerName) {
    if (isset($_SERVER[$serverKey]) && $_SERVER[$serverKey] !== '') {
        $reqHeaders[] = $headerName . ': ' . $_SERVER[$serverKey];
    }
}
if (!empty($_SERVER['HTTP_HOST'])) {
    $reqHeaders[] = 'Host: ' . $_SERVER['HTTP_HOST'];
    $reqHeaders[] = 'X-Forwarded-Host: ' . $_SERVER['HTTP_HOST'];
}
$reqHeaders[] = 'X-Forwarded-Proto: ' . ($isHttps ? 'https' : 'http');
if (!empty($_SERVER['REMOTE_ADDR'])) {
    $reqHeaders[] = 'X-Forwarded-For: ' . $_SERVER['REMOTE_ADDR'];
}
$reqHeaders[] = 'Expect:';

function doProxyRequest(string $url, string $method, array $headers, string $body): array
{
    $respHeaders = [];
    $ch = curl_init($url);
    curl_setopt($ch, CURLOPT_CUSTOMREQUEST, $method);
    curl_setopt($ch, CURLOPT_RETURNTRANSFER, true);
    curl_setopt($ch, CURLOPT_FOLLOWLOCATION, false);
    curl_setopt($ch, CURLOPT_CONNECTTIMEOUT, 3);
    curl_setopt($ch, CURLOPT_TIMEOUT, 60);
    curl_setopt($ch, CURLOPT_HTTPHEADER, $headers);
    if ($method !== 'GET' && $method !== 'HEAD') {
        curl_setopt($ch, CURLOPT_POSTFIELDS, $body);
    }
    curl_setopt($ch, CURLOPT_HEADERFUNCTION, static function ($ch, string $line) use (&$respHeaders): int {
        $trimmed = trim($line);
        if ($trimmed !== '' && stripos($trimmed, 'HTTP/') !== 0) {
            $respHeaders[] = $trimmed;
        }
        return strlen($line);
    });

    $respBody = curl_exec($ch);
    $errno = curl_errno($ch);
    $error = curl_error($ch);
    $status = (int) curl_getinfo($ch, CURLINFO_HTTP_CODE);
    curl_close($ch);

    return [$status, $respHeaders, $respBody, $errno, $error];
}

[$status, $respHeaders, $respBody, $errno, $error] = doProxyRequest($targetUrl, $method, $reqHeaders, $rawBody);

// Auto-start backend once if it was stopped by shared hosting idle limits
if ($errno === CURLE_COULDNT_CONNECT || $errno === 7) {
    $starter = $appDir . '/scripts/ensure-running.sh';
    if (is_file($starter) && function_exists('shell_exec')) {
        @shell_exec('bash ' . escapeshellarg($starter) . ' ' . escapeshellarg($appDir) . ' >/dev/null 2>&1');
        [$status, $respHeaders, $respBody, $errno, $error] = doProxyRequest($targetUrl, $method, $reqHeaders, $rawBody);
    }
}

if ($errno !== 0 || $respBody === false) {
    http_response_code(503);
    header('Content-Type: text/html; charset=utf-8');
    echo '<!doctype html><html lang="id"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Server Sedang Memulai — PT. SILEM DELAPAN JAYA</title></head>'
        . '<body style="font-family:system-ui,sans-serif;max-width:560px;margin:60px auto;padding:20px;color:#0f172a;">'
        . '<h2>Server Aplikasi Belum Aktif</h2>'
        . '<p>Backend aplikasi (<code>127.0.0.1:' . $port . '</code>) belum merespons.</p>'
        . '<p>Jalankan perintah berikut di <strong>Terminal cPanel</strong> atau pasang di <strong>Cron Jobs</strong>:</p>'
        . '<pre style="background:#f1f5f9;padding:12px;border-radius:8px;overflow:auto;">bash ~/app.ptsilemdelapanjaya.com/scripts/ensure-running.sh</pre>'
        . '<p style="color:#64748b;font-size:13px;">Detail teknis: ' . htmlspecialchars($error, ENT_QUOTES, 'UTF-8') . '</p>'
        . '</body></html>';
    exit;
}

http_response_code($status > 0 ? $status : 200);
$hopByHop = ['transfer-encoding', 'connection', 'keep-alive', 'content-length'];
foreach ($respHeaders as $h) {
    $colon = strpos($h, ':');
    if ($colon === false) {
        continue;
    }
    $name = strtolower(trim(substr($h, 0, $colon)));
    if (in_array($name, $hopByHop, true)) {
        continue;
    }
    header($h, false);
}

if ($method !== 'HEAD') {
    echo $respBody;
}
