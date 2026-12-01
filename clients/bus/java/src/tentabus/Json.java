package tentabus;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * Minimal JSON reader/writer (the JDK has none). Parses to Map (insertion
 * ordered), List, String, Long (integer literals), Double, Boolean and null.
 */
public final class Json {
    private final String s;
    private int i;
    private int depth;

    private Json(String s) {
        this.s = s;
    }

    /** Parses a complete JSON document; throws IllegalArgumentException on bad input. */
    public static Object parse(String text) {
        Json p = new Json(text);
        Object v = p.value();
        p.skip();
        if (p.i != text.length()) throw p.bad("trailing data");
        return v;
    }

    /** The text as a quoted JSON string literal. */
    public static String quote(String text) {
        StringBuilder b = new StringBuilder(text.length() + 2).append('"');
        for (int k = 0; k < text.length(); k++) {
            char c = text.charAt(k);
            switch (c) {
                case '"' -> b.append("\\\"");
                case '\\' -> b.append("\\\\");
                case '\n' -> b.append("\\n");
                case '\r' -> b.append("\\r");
                case '\t' -> b.append("\\t");
                default -> {
                    if (c < 0x20) b.append(String.format("\\u%04x", (int) c));
                    else b.append(c);
                }
            }
        }
        return b.append('"').toString();
    }

    private IllegalArgumentException bad(String why) {
        return new IllegalArgumentException("invalid JSON at " + i + ": " + why);
    }

    private void skip() {
        while (i < s.length() && " \t\r\n".indexOf(s.charAt(i)) >= 0) i++;
    }

    private Object value() {
        skip();
        if (i >= s.length()) throw bad("unexpected end");
        if (depth > 64) throw bad("too deep");
        char c = s.charAt(i);
        switch (c) {
            case '{': {
                i++;
                depth++;
                Map<String, Object> m = new LinkedHashMap<>();
                skip();
                if (peek('}')) {
                    i++;
                    depth--;
                    return m;
                }
                for (;;) {
                    skip();
                    String k = string();
                    skip();
                    expect(':');
                    m.put(k, value());
                    skip();
                    if (peek(',')) {
                        i++;
                        continue;
                    }
                    expect('}');
                    break;
                }
                depth--;
                return m;
            }
            case '[': {
                i++;
                depth++;
                List<Object> l = new ArrayList<>();
                skip();
                if (peek(']')) {
                    i++;
                    depth--;
                    return l;
                }
                for (;;) {
                    l.add(value());
                    skip();
                    if (peek(',')) {
                        i++;
                        continue;
                    }
                    expect(']');
                    break;
                }
                depth--;
                return l;
            }
            case '"':
                return string();
            default:
                if (s.startsWith("true", i)) {
                    i += 4;
                    return Boolean.TRUE;
                }
                if (s.startsWith("false", i)) {
                    i += 5;
                    return Boolean.FALSE;
                }
                if (s.startsWith("null", i)) {
                    i += 4;
                    return null;
                }
                return number();
        }
    }

    private boolean peek(char c) {
        return i < s.length() && s.charAt(i) == c;
    }

    private void expect(char c) {
        if (!peek(c)) throw bad("expected '" + c + "'");
        i++;
    }

    private Object number() {
        int start = i;
        boolean integer = true;
        while (i < s.length() && "+-0123456789.eE".indexOf(s.charAt(i)) >= 0) {
            if (".eE".indexOf(s.charAt(i)) >= 0) integer = false;
            i++;
        }
        if (start == i) throw bad("unexpected character");
        String tok = s.substring(start, i);
        try {
            if (integer) {
                try {
                    return Long.parseLong(tok);
                } catch (NumberFormatException overflow) {
                    return Double.parseDouble(tok);
                }
            }
            return Double.parseDouble(tok);
        } catch (NumberFormatException e) {
            throw bad("bad number");
        }
    }

    private String string() {
        expect('"');
        StringBuilder b = new StringBuilder();
        while (i < s.length() && s.charAt(i) != '"') {
            char c = s.charAt(i++);
            if (c != '\\') {
                b.append(c);
                continue;
            }
            if (i >= s.length()) throw bad("bad escape");
            char e = s.charAt(i++);
            switch (e) {
                case '"' -> b.append('"');
                case '\\' -> b.append('\\');
                case '/' -> b.append('/');
                case 'b' -> b.append('\b');
                case 'f' -> b.append('\f');
                case 'n' -> b.append('\n');
                case 'r' -> b.append('\r');
                case 't' -> b.append('\t');
                case 'u' -> {
                    if (i + 4 > s.length()) throw bad("bad \\u escape");
                    try {
                        b.append((char) Integer.parseInt(s.substring(i, i + 4), 16));
                    } catch (NumberFormatException ex) {
                        throw bad("bad \\u escape");
                    }
                    i += 4;
                }
                default -> throw bad("bad escape");
            }
        }
        expect('"');
        return b.toString();
    }
}
