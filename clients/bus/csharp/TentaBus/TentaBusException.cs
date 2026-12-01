using System.Text.Json;

namespace TentaBus;

/// <summary>
/// An error from the node (HTTP status plus <c>error.code</c>) or, with
/// <see cref="HttpStatus"/> 0, a local failure (transport, unparsable answer).
/// Both error shapes the node uses are understood:
/// <c>{"error":{"type","message","code"}}</c> and the flat
/// <c>{"error":"bus_instance_not_found"}</c>.
/// </summary>
public class TentaBusException : Exception
{
    public int HttpStatus { get; }

    /// <summary>error.type; empty for the flat shape.</summary>
    public string Type { get; }

    /// <summary>error.code or the flat "error" string; "client_*" for local failures.</summary>
    public string Code { get; }

    public string ErrorMessage { get; }

    /// <summary>Retry-After in seconds; -1 when the header was absent.</summary>
    public long RetryAfterSeconds { get; }

    public string Body { get; }

    public TentaBusException(int httpStatus, string type, string code, string message,
        long retryAfterSeconds, string body, Exception? inner = null)
        : base($"TentaBus HTTP {httpStatus} [{code}] {message}", inner)
    {
        HttpStatus = httpStatus;
        Type = type;
        Code = code;
        ErrorMessage = message;
        RetryAfterSeconds = retryAfterSeconds;
        Body = body;
    }

    /// <summary>Builds the exception for a non-2xx answer; <paramref name="retryAfter"/> is the header value or null.</summary>
    public static TentaBusException FromResponse(int status, string? body, string? retryAfter)
    {
        string type = "", code = "", message = "";
        try
        {
            using var doc = JsonDocument.Parse(body ?? "");
            if (doc.RootElement.ValueKind == JsonValueKind.Object &&
                doc.RootElement.TryGetProperty("error", out var error))
            {
                if (error.ValueKind == JsonValueKind.Object)
                {
                    type = Str(error, "type");
                    code = Str(error, "code");
                    message = Str(error, "message");
                }
                else if (error.ValueKind == JsonValueKind.String)
                {
                    code = error.GetString() ?? "";
                    message = Str(doc.RootElement, "message");
                }
            }
        }
        catch (JsonException)
        {
            // a proxy's HTML page: the status and the raw body are all there is
        }

        long retry = long.TryParse(retryAfter?.Trim(), out var seconds) ? seconds : -1;
        return new TentaBusException(status, type, code, message, retry, body ?? "");
    }

    public static TentaBusException Local(string code, string message, Exception? inner = null) =>
        new(0, "", code, message, -1, "", inner);

    private static string Str(JsonElement obj, string name) =>
        obj.TryGetProperty(name, out var v) && v.ValueKind == JsonValueKind.String ? v.GetString() ?? "" : "";
}
