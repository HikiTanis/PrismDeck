using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading.Tasks;

namespace CodexConversationManager;

internal static class CodexSessionIndexSelfTest
{
    private static void Check(bool ok, string reason)
    {
        if (!ok) throw new InvalidOperationException("Codex session index: " + reason);
    }

    internal static void Run(string root)
    {
        string temp = Path.Combine(root, "session-index-" + Guid.NewGuid().ToString("N"));
        string home = Directory.CreateDirectory(Path.Combine(temp, "home")).FullName;
        string other = Directory.CreateDirectory(Path.Combine(temp, "other")).FullName;
        string local = Directory.CreateDirectory(Path.Combine(temp, "local")).FullName;
        string folder = Path.Combine(local, "PrismDeck");
        string hash = Convert.ToBase64String(new byte[32]);
        var paths = Enumerable.Range(0, 128).Select(i => Path.Combine(home, "private-path-" + i)).ToArray();
        CodexSessionIndex Open() => CodexSessionIndex.OpenInRoot(home, local);
        var index = Open();
        Check(index != null && !Directory.Exists(folder), "a read created cache files");
        Parallel.For(0, paths.Length, i => index.Put(paths[i], new CodexSessionIndex.Entry
        {
            Size = 99 + i, Count = 5, Hash = hash,
            Fields = new Dictionary<string, string> { ["id"] = "private-scalar-" + i, ["parent"] = null }
        }));
        index.Save(paths);
        string file = Directory.GetFiles(folder).Single();
        string plain = Encoding.UTF8.GetString(File.ReadAllBytes(file));
        Check(!plain.Contains("private-path-") && !plain.Contains("private-scalar-"), "plaintext metadata");
        index = Open();
        Parallel.For(0, paths.Length, i =>
        {
            Check(index.TryGet(paths[i], out var e) && e.Size == 99 + i && e.Count == 5 && e.Hash == hash &&
                e.Fields["id"] == "private-scalar-" + i && e.Fields["parent"] == null, "metadata mismatch");
            e.Fields.Clear();
        });
        Check(!CodexSessionIndex.OpenInRoot(other, local).TryGet(paths[0], out _), "cross-home hit");
        var before = File.GetLastWriteTimeUtc(file);
        index.Save(paths);
        Check(File.GetLastWriteTimeUtc(file) == before, "unchanged inventory was rewritten");
        index.Save(paths.Skip(1));
        index = Open();
        Check(!index.TryGet(paths[0], out _) && index.TryGet(paths[1], out var kept) &&
            kept.Fields.Count == 2, "prune or snapshot isolation failed");
        using (var held = new FileStream(file, FileMode.Open, FileAccess.Read, FileShare.None))
        {
            index.Save(Array.Empty<string>());
            Check(Open() == null, "exclusive lock was ignored");
        }
        Check(Directory.GetFiles(folder).Length == 1, "temporary file leak");
        Check(CodexSessionIndex.OpenInRoot(home, home) == null && !Directory.Exists(Path.Combine(home, "PrismDeck")),
            "cache overlaps Codex home");
        File.WriteAllText(file, "not SQLite");
        Check(Open()?.TryGet(paths[1], out _) != true, "accepted corrupt SQLite file");
    }
}
