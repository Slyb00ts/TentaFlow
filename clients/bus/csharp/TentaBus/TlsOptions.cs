using System.Net.Http;
using System.Net.Security;
using System.Security.Cryptography.X509Certificates;

namespace TentaBus;

/// <summary>
/// How the client verifies the node's HTTPS certificate. Nodes usually serve a
/// self-signed certificate: give <see cref="CaFile"/> (PEM, one or more CA
/// certificates, or the node's own self-signed certificate) and the server chain
/// is validated against exactly those roots (host name still checked, no
/// revocation check). <see cref="Insecure"/> turns verification off.
/// </summary>
/// <param name="CaFile">Path of a PEM file with the trusted certificate(s); null = system trust store.</param>
/// <param name="Insecure">DEVELOPMENT ONLY: accept any server certificate. Never use against a production node.</param>
public sealed record TlsOptions(string? CaFile = null, bool Insecure = false)
{
    /// <summary>Reads TENTABUS_CA_FILE and TENTABUS_INSECURE=1 (what the example uses).</summary>
    public static TlsOptions FromEnvironment()
    {
        var ca = Environment.GetEnvironmentVariable("TENTABUS_CA_FILE");
        var insecure = Environment.GetEnvironmentVariable("TENTABUS_INSECURE") == "1";
        return new TlsOptions(string.IsNullOrEmpty(ca) ? null : ca, insecure);
    }

    /// <summary>The transport for these options; throws <c>client_tls_config</c> for an unreadable CA file.</summary>
    public HttpClientHandler CreateHandler()
    {
        var handler = new HttpClientHandler();
        if (Insecure)
        {
            handler.ServerCertificateCustomValidationCallback = (_, _, _, _) => true;
        }
        else if (CaFile is not null)
        {
            handler.ServerCertificateCustomValidationCallback = CreateValidator(LoadRoots(CaFile));
        }

        return handler;
    }

    /// <summary>Loads the PEM certificates of <paramref name="path"/>; at least one is required.</summary>
    public static X509Certificate2Collection LoadRoots(string path)
    {
        var roots = new X509Certificate2Collection();
        try
        {
            roots.ImportFromPemFile(path);
        }
        catch (Exception e) when (e is System.Security.Cryptography.CryptographicException or IOException
                                      or UnauthorizedAccessException or ArgumentException)
        {
            throw TentaBusException.Local("client_tls_config", $"cannot read CA file '{path}': {e.Message}", e);
        }

        if (roots.Count == 0)
            throw TentaBusException.Local("client_tls_config", $"CA file '{path}' holds no certificate");
        return roots;
    }

    /// <summary>
    /// Validation callback trusting only <paramref name="roots"/>: the chain must end in one of
    /// them, and a host-name mismatch or a missing certificate still fails.
    /// </summary>
    public static Func<HttpRequestMessage, X509Certificate2?, X509Chain?, SslPolicyErrors, bool> CreateValidator(
        X509Certificate2Collection roots) =>
        (_, certificate, presented, errors) =>
        {
            if (certificate is null) return false;
            if ((errors & (SslPolicyErrors.RemoteCertificateNameMismatch | SslPolicyErrors.RemoteCertificateNotAvailable)) != 0)
                return false;
            using var chain = new X509Chain();
            chain.ChainPolicy.TrustMode = X509ChainTrustMode.CustomRootTrust;
            chain.ChainPolicy.CustomTrustStore.AddRange(roots);
            chain.ChainPolicy.RevocationMode = X509RevocationMode.NoCheck;
            if (presented is not null)
            {
                foreach (var element in presented.ChainElements)
                    if (element.Certificate.Thumbprint != certificate.Thumbprint)
                        chain.ChainPolicy.ExtraStore.Add(element.Certificate);
            }

            return chain.Build(certificate);
        };
}
