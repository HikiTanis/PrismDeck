using System;
using System.IO;

namespace CodexConversationManager;

internal static class CodexCliVersionCacheSelfTest
{
    private static void Check(bool valid, string reason)
    {
        if (!valid) throw new InvalidOperationException("CLI version cache: " + reason);
    }

    internal static void Run(string tempRoot)
    {
        string area = Path.Combine(tempRoot, "cli-version-" + Guid.NewGuid().ToString("N"));
        string local = Directory.CreateDirectory(Path.Combine(area, "local")).FullName;
        string home = Directory.CreateDirectory(Path.Combine(area, "home")).FullName;
        string folder = Path.Combine(local, "PrismDeck");
        string candidate = Path.Combine(area, "codex.exe");
        File.WriteAllText(candidate, "aaaa");
        DateTime initialTime = File.GetLastWriteTimeUtc(candidate);
        int probes = 0;
        Version reported = new Version(0, 150, 1);
        Version Probe(string path)
        {
            Check(path == candidate, "a cache entry replaced the discovered executable");
            probes++;
            return reported;
        }
        Version Read() => CodexCliVersionCache.GetOrProbeInRoot(candidate, Probe, local, home);

        Check(Read() == reported && Read() == reported && probes == 1, "fresh cache did not avoid a second probe");
        string[] entries = Directory.GetFiles(folder);
        Check(entries.Length == 1, "unexpected cache output");
        File.WriteAllText(candidate, "bbbb");
        File.SetLastWriteTimeUtc(candidate, initialTime);
        reported = new Version(0, 151, 2);
        Check(Read() == reported && probes == 2, "same-size, same-time edit reused the old CLI version");

        File.WriteAllText(entries[0], "2099.999.9|C:\\other\\codex.exe");
        Check(Read() == reported && probes == 3, "accepted untrusted cache content");
        File.WriteAllBytes(entries[0], new byte[8192]);
        reported = new Version(0, 0);
        Read();
        Read();
        Check(probes == 5, "probe failure was cached");
        reported = new Version(0, 152);
        Check(Read() == reported && Read() == reported && probes == 6, "failed to recover from invalid cache");

        string overlap = Directory.CreateDirectory(Path.Combine(home, "sessions")).FullName;
        CodexCliVersionCache.GetOrProbeInRoot(candidate, Probe, overlap, home);
        Check(probes == 7 && Directory.GetFileSystemEntries(overlap).Length == 0, "wrote a cache into the Codex home");

        File.WriteAllText(candidate, "cccc");
        reported = new Version(0, 153);
        using (var held = new FileStream(entries[0], FileMode.Open, FileAccess.Read, FileShare.Read))
        {
            for (int i = 0; i < 3; i++) Check(Read() == reported, "locked record prevented version detection");
            Check(probes == 10 && Directory.GetFileSystemEntries(folder).Length == 1, "failed writes leaked staging files");
        }
        Check(Read() == reported && Read() == reported && probes == 11, "failed to refresh after a sharing conflict");
        File.Delete(candidate);
        Check(Read() == reported && probes == 12, "used a cached version after the candidate disappeared");
    }
}
