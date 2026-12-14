using System;
using System.Collections.Generic;
using System.IO;
using System.Text;

namespace CodexConversationManager;

internal static class DeletionHeaderSafetySelfTest
{
    // Raw Zstandard blocks keep the encoded length identical when only the
    // parent ID in the middle of a large header is rewritten.
    private static void WriteFrame(string path, string content)
    {
        var bytes = Encoding.UTF8.GetBytes(content);
        using var output = new BinaryWriter(File.Create(path));
        output.Write(0xfd2fb528u);
        output.Write((byte)0xa0); // Single segment, 4-byte size.
        output.Write(bytes.Length);
        for (int offset = 0; offset < bytes.Length;)
        {
            int count = Math.Min(65536, bytes.Length - offset);
            int block = (count << 3) | (offset + count == bytes.Length ? 1 : 0);
            output.Write((byte)block);
            output.Write((byte)(block >> 8));
            output.Write((byte)(block >> 16));
            output.Write(bytes, offset, count);
            offset += count;
        }
    }

    internal static void Run(string root)
    {
        string previous = Environment.GetEnvironmentVariable("CODEX_HOME");
        string previousLocal = Environment.GetEnvironmentVariable("LOCALAPPDATA");
        string home = Path.Combine(root, "header-proof-" + Guid.NewGuid().ToString("N"));
        var dir = Directory.CreateDirectory(Path.Combine(home, "sessions"));
        try
        {
            Environment.SetEnvironmentVariable("CODEX_HOME", home);
            string local = Directory.CreateDirectory(Path.Combine(root, "header-local")).FullName;
            Environment.SetEnvironmentVariable("LOCALAPPDATA", local);
            string id = Guid.NewGuid().ToString(), other = Guid.NewGuid().ToString(), child = Guid.NewGuid().ToString();
            string path = Path.Combine(dir.FullName, "root.jsonl");
            string compressed = Path.Combine(dir.FullName, "child.jsonl.zst");
            string Header(string thread, string parent, string padding = "") =>
                JsonSerialization.NewSerializer().Serialize(new {
                    type = "session_meta", payload = new {
                        id = thread, cwd = root, history_mode = "legacy", source = "cli",
                        thread_source = parent == null ? "user" : "subagent",
                        padding, parent_thread_id = parent, suffix = padding
                    }
                });
            File.WriteAllText(path, Header(id, null), new UTF8Encoding(false));
            using (var raw = new ConversationStorage.DeletionHeaders.HeaderInput(path))
            {
                var buffer = new byte[8];
                raw.Read(buffer, 0, buffer.Length);
                raw.Finish();
                if (raw.Read(buffer, 0, buffer.Length) != buffer.Length || raw.Count != buffer.Length)
                    throw new InvalidOperationException("Preview reads extended the header proof.");
            }
            string padding = new string('x', 160000);
            WriteFrame(compressed, Header(child, other, padding) + "\n");
            // A list warms the next request, but no execution request is
            // permitted to inherit an identity from that persistent cache.
            var cold = CodexCatalog.ScanDesktop(home, desktopList: true);
            var store = CodexSessionIndex.Open(home);
            if (cold.Projects.Count == 0 || store == null || !store.TryGet(compressed, out var entry) ||
                entry.Fields.ContainsKey("padding") || entry.Fields.ContainsKey("suffix") ||
                !store.TryGet(path, out var rootEntry))
                throw new InvalidOperationException("List did not warm the projected header index.");
            var warm = CodexHeaderCache.Open(home);
            var planning = new ConversationStorage.DeletionHeaders { AllowDiskCache = true };
            if (!warm.TryRead(compressed, planning, out var payload) || (string)payload["parent_thread_id"] != other ||
                warm.TryRead(compressed, new ConversationStorage.DeletionHeaders(), out _))
                throw new InvalidOperationException("Invalid cache boundary for delete verification.");
            var savedTime = File.GetLastWriteTimeUtc(compressed);
            WriteFrame(compressed, Header(child, id, padding) + "\n");
            File.SetLastWriteTimeUtc(compressed, savedTime);
            if (warm.TryRead(compressed, planning, out _))
                throw new InvalidOperationException("Stale cached parent was accepted after replacement.");
            // Even a correctly encrypted but incorrect projection must not
            // change the fresh graph used to execute the deletion.
            WriteFrame(compressed, Header(child, other, padding) + "\n");
            entry.Fields["parent_thread_id"] = id;
            store.Put(compressed, entry);
            store.Save(new[] { path, compressed });
            var headers = new ConversationStorage.DeletionHeaders();
            NativeSessionCatalog.Scan(home, metadataOnly: true, deletionHeaders: headers);
            if (headers.Read(compressed).ParentThreadId != other)
                throw new InvalidOperationException("Execution trusted a persistent identity.");
            var session = new SessionInfo { ThreadId = id, SessionPath = path, Cwd = root };
            var groups = new Dictionary<SessionInfo, List<SessionInfo>> { [session] = new() { session } };
            void Preview() => ConversationStorage.PreviewBatchDeletionFiles(new[] {session}, groups, headers);
            void MustReject(string reason)
            {
                try { Preview(); }
                catch (IOException) { return; }
                throw new InvalidOperationException("Deletion scope missed " + reason);
            }
            // With the unrelated file locked, the first preview can only
            // succeed if it uses the identities from the completed scan.
            using (File.Open(compressed, FileMode.Open, FileAccess.Read, FileShare.None))
            {
                Preview();
                MustReject("reused a single scan for a second preview");
            }
            NativeSessionCatalog.Scan(home, metadataOnly: true, deletionHeaders: headers);
            using (File.Open(compressed, FileMode.Open, FileAccess.Read, FileShare.None))
            {
                bool blocked = false;
                try { _ = new ConversationStorage.DeletionGraph(headers); }
                catch (IOException) { blocked = true; }
                if (!blocked) throw new InvalidOperationException("Pre-send check reused the preview scan.");
            }
            Preview();
            var first = headers.Read(compressed);
            if (first.ParentThreadId != other || !ReferenceEquals(first, headers.Read(compressed)))
                throw new InvalidOperationException("Verified compressed identity was not reused.");
            var timestamp = File.GetLastWriteTimeUtc(compressed);
            long size = new FileInfo(compressed).Length;
            WriteFrame(compressed, Header(child, id, padding) + "\n");
            File.SetLastWriteTimeUtc(compressed, timestamp);
            if (new FileInfo(compressed).Length != size || headers.Read(compressed).ParentThreadId != id)
                throw new InvalidOperationException("Same-size compressed header change was missed.");
            MustReject("changed parent in compressed header");
            File.Delete(compressed);
            Preview();
            string archive = Directory.CreateDirectory(Path.Combine(home, "archived_sessions")).FullName;
            string added = Path.Combine(archive, "new-child.jsonl");
            File.WriteAllText(added, Header(child, id) + "\n", new UTF8Encoding(false));
            MustReject("new child file");
            NativeSessionCatalog.Scan(home, metadataOnly: true, deletionHeaders: headers);
            MustReject("archived child in a single-pass preview");
            File.WriteAllText(added, Header(child, id).Replace("\"session_meta\"", "\"SESSION_META\""));
            bool invalid = false;
            try { NativeSessionCatalog.Scan(home, metadataOnly: true, deletionHeaders: headers); }
            catch (InvalidDataException) { invalid = true; }
            if (!invalid) throw new InvalidOperationException("A malformed archived header passed a strict scan.");
            File.Delete(added);
            NativeSessionCatalog.Scan(home, metadataOnly: true, deletionHeaders: headers);
            WinSqliteMaintenance.CreateTargetedIndexTestDatabase(Path.Combine(home, "state_5.sqlite"));
            File.WriteAllText(added, Header(child, id) + "\n", new UTF8Encoding(false));
            TargetedThreadIndexer.IndexMetadata(home, TargetedThreadIndexer.ReadIdentityMetadata(added));
            File.Delete(added);
            MustReject("new SQLite edge after the child file disappeared");
        }
        finally
        {
            Environment.SetEnvironmentVariable("CODEX_HOME", previous);
            Environment.SetEnvironmentVariable("LOCALAPPDATA", previousLocal);
        }
    }
}
