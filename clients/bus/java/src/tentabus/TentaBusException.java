package tentabus;

import java.util.Map;

/**
 * An error from the node (HTTP status plus error.code) or, with httpStatus 0,
 * a local failure (transport, unparsable answer). Both error shapes the node
 * uses are understood: {"error":{"type","message","code"}} and the flat
 * {"error":"bus_instance_not_found"}.
 */
public class TentaBusException extends RuntimeException {
    private static final long serialVersionUID = 1L;

    private final int httpStatus;
    private final String type;
    private final String code;
    private final String errorMessage;
    private final long retryAfterSeconds;
    private final String body;

    public TentaBusException(int httpStatus, String type, String code, String message,
                             long retryAfterSeconds, String body, Throwable cause) {
        super("TentaBus HTTP " + httpStatus + " [" + code + "] " + message, cause);
        this.httpStatus = httpStatus;
        this.type = type;
        this.code = code;
        this.errorMessage = message;
        this.retryAfterSeconds = retryAfterSeconds;
        this.body = body;
    }

    /** Builds the exception for a non-2xx answer; retryAfter is the header value or null. */
    public static TentaBusException fromResponse(int status, String body, String retryAfter) {
        String type = "", code = "", message = "";
        try {
            Object root = Json.parse(body == null ? "" : body);
            if (root instanceof Map<?, ?> m && m.get("error") != null) {
                Object e = m.get("error");
                if (e instanceof Map<?, ?> nested) {
                    type = str(nested.get("type"));
                    code = str(nested.get("code"));
                    message = str(nested.get("message"));
                } else if (e instanceof String flat) {
                    code = flat;
                    message = str(m.get("message"));
                }
            }
        } catch (IllegalArgumentException notJson) {
            // a proxy's HTML page: status and raw body are all there is
        }
        long retry = -1;
        if (retryAfter != null) {
            try {
                retry = Long.parseLong(retryAfter.trim());
            } catch (NumberFormatException ignored) {
                // an HTTP-date form; not used by the node
            }
        }
        return new TentaBusException(status, type, code, message, retry, body, null);
    }

    public static TentaBusException local(String code, String message, Throwable cause) {
        return new TentaBusException(0, "", code, message, -1, "", cause);
    }

    private static String str(Object o) {
        return o instanceof String s ? s : "";
    }

    /** HTTP status; 0 when the node never answered. */
    public int httpStatus() {
        return httpStatus;
    }

    /** error.type; empty for the flat shape. */
    public String type() {
        return type;
    }

    /** error.code or the flat "error" string; "client_*" for local failures. */
    public String code() {
        return code;
    }

    public String errorMessage() {
        return errorMessage;
    }

    /** Retry-After seconds, -1 when the header was absent. */
    public long retryAfterSeconds() {
        return retryAfterSeconds;
    }

    public String body() {
        return body;
    }
}
