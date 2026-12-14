using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;

namespace CodexConversationManager;

// Immutable snapshots survive the short-lived bridge processes. The source is
// never changed. A changed/deleted/recompressed source cannot reuse its snapshot.
internal static class DesktopPreviewCache
{
    internal sealed class Message
    {
        public string role { get; set; }
        public string time { get; set; }
        public string text { get; set; }
        public bool truncated { get; set; }
    }
    internal sealed class Navigation
    {
        public int index { get; set; }
        public int number { get; set; }
        public string question { get; set; }
        public string answer { get; set; }
    }
    internal sealed class Index
    {
        public List<long> offsets { get; set; } = new List<long>();
        public List<Navigation> navigation { get; set; } = new List<Navigation>();
    }
    private static string Root
    {
        get
        {
            string local = Environment.GetEnvironmentVariable("LOCALAPPDATA");
            if (string.IsNullOrWhiteSpace(local) || !Path.IsPathRooted(local))
                local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            return Path.Combine(local, "CodexConversationManager", "PreviewCache-v1");
        }
    }
    private static string Key(DesktopReadBridge.Request request, string home, string path)
    {
        if (string.IsNullOrWhiteSpace(path) || !Path.IsPathRooted(path)) return null;
        string full = Path.GetFullPath(path);
        string prefix = Path.GetFullPath(home).TrimEnd('\\', '/') + Path.DirectorySeparatorChar;
        if (!full.StartsWith(prefix, StringComparison.OrdinalIgnoreCase)) return null;
        FileInfo file = new FileInfo(full);
        if (!file.Exists) return null;
        // Disallow cache access through links, just like the catalog scanner.
        for (string current = full; current.Length >= prefix.Length; current = Path.GetDirectoryName(current))
            if ((File.GetAttributes(current) & FileAttributes.ReparsePoint) != 0) return null;
        string lineage = request.provider == "codex" ? CodexRolloutHistory.Resolve(home, full, request.id).Fingerprint : string.Empty;
        return DesktopOperations.Hash(string.Join("\n", "v2", lineage, request.provider, request.language, prefix.ToUpperInvariant(), request.projectId, request.id, full.ToUpperInvariant(), file.Length, file.LastWriteTimeUtc.Ticks, file.CreationTimeUtc.Ticks));
    }
    public static object TryRead(DesktopReadBridge.Request request, string home)
    {
        if (request.provider == "codex")
        {
            if (string.IsNullOrWhiteSpace(request.sessionPath) || !Guid.TryParse(request.id, out Guid id)) return null;
            string database = WinSqliteMaintenance.FindActiveDatabase(home);
            if (string.IsNullOrWhiteSpace(database)) return null;
            var rows = WinSqliteReader.ReadThreads(database, id);
            if (rows.Count != 1 || rows[0].Id != request.id) return null;
            var session = NativeSessionCatalog.IndexedPreview(home, rows[0], request.sessionPath);
            if (session == null) return null;
            // Derive the project from the live desktop registry and the actual
            // header, not from the caller's path or a cached project assignment.
            if (CodexCatalog.IndexedProjectId(home, session) != request.projectId) return null;
            var result = Create(request, home, session);
            // The active head can move during decompression. Discard the stale page.
            var current = WinSqliteReader.ReadThreads(database, id);
            if (current.Count != 1 || current[0].RolloutPath != rows[0].RolloutPath ||
                current[0].Cwd != rows[0].Cwd)
                throw new IOException("Conversation changed. Refresh the list.");
            return result;
        }
        string key = Key(request, home, request.sessionPath);
        return key == null ? null : Read(key, request.offset ?? 0, request.omitNavigation);
    }

    // Older engines use the JSON index and ignore bytes beyond the last message.
    // A footer lets later pages seek directly without parsing the entire Q&A rail.
    private const long OffsetMagic = 0x315844494D434350;
    private const int FooterBytes = sizeof(int) + sizeof(long);
    private static bool SeekPage(BinaryReader reader, int offset, out int total)
    {
        total = 0;
        var stream = reader.BaseStream;
        if (stream.Length < FooterBytes) return false;
        stream.Position = stream.Length - FooterBytes;
        total = reader.ReadInt32();
        if (reader.ReadInt64() != OffsetMagic || total < 0) return false;
        long start = stream.Length - FooterBytes - total * (long)sizeof(long);
        if (start < 0) return false;
        if (offset >= total) return true;
        stream.Position = start + offset * (long)sizeof(long);
        long position = reader.ReadInt64();
        if (position < 0 || position >= start) return false;
        stream.Position = position;
        return true;
    }

    private static object Page(string key, int offset, List<Message> messages, int total, List<Navigation> navigation, bool cacheHit)
    {
        int nextOffset = offset + messages.Count;
        return new { messages, total, nextOffset, hasMore = nextOffset < total, revision = key, cacheHit, navigation };
    }

    private static object Read(string key, int offset, bool omitNavigation)
    {
        if (offset < 0) throw new InvalidDataException("Invalid preview offset.");
        string indexPath = Path.Combine(Root, key + ".json"), bodyPath = Path.Combine(Root, key + ".bin");
        try
        {
            if (!File.Exists(indexPath) || !File.Exists(bodyPath)) return null;
            if (File.GetLastWriteTimeUtc(indexPath) < DateTime.UtcNow.AddHours(-24)) return null;
            var serializer = JsonSerialization.NewSerializer();
            var page = new List<Message>();
            int total;
            var navigation = new List<Navigation>();
            using (FileStream stream = new FileStream(bodyPath, FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete))
            using (BinaryReader reader = new BinaryReader(stream, Encoding.UTF8))
            {
                if (!omitNavigation || offset == 0 || !SeekPage(reader, offset, out total))
                {
                    Index index = serializer.Deserialize<Index>(File.ReadAllText(indexPath, Encoding.UTF8));
                    if (index?.offsets == null || index.navigation == null) return null;
                    total = index.offsets.Count;
                    if (!omitNavigation || offset == 0) navigation = index.navigation;
                    if (offset < total) stream.Position = index.offsets[offset];
                }
                for (int i = offset; i < total && i < (long)offset + 20; i++)
                    page.Add(serializer.Deserialize<Message>(reader.ReadString()));
            }
            File.SetLastAccessTimeUtc(indexPath, DateTime.UtcNow);
            return Page(key, offset, page, total, navigation, true);
        }
        catch (Exception e) when (e is IOException || e is ArgumentException || e is InvalidOperationException) { return null; }
    }
    public static object Create(DesktopReadBridge.Request request, string home, SessionInfo session)
    {
        session.EnsureHistorySelected();
        string path = CodexCatalog.ResolveSessionPath(session);
        string key = Key(request, home, path);
        if (key == null) throw new IOException("Conversation changed. Refresh the list.");
        return GetOrCreate(key,request.offset ?? 0,request.omitNavigation,accept => {
            void Emit(ConversationMessage message)
            {
                string text = message.Text;
                accept(new Message { role = message.IsNotice ? "notice" : message.IsUser ? "user" : "assistant", time = message.DisplayTime,
                    text = text, truncated = text.Length > 100000 });
            }
            if (BackendContext.IsDsh)
                foreach (var message in DshService.ReadConversation(session).Messages) Emit(message);
            else
                ConversationReader.Read(session, Emit);
            if (key != Key(request, home, path)) throw new IOException("Conversation changed while reading. Please reopen it.");
        });
    }
    public static object Antigravity(DesktopReadBridge.Request request)
    {
        const string script = "antigravity/backend.cjs";
        if (AntigravityPaths.Overlap(Root, request.home))
            throw new IOException("The preview cache overlaps the data folder.");
        var identity = new { action = "previewKey", request.provider, request.id, request.home, request.projectId, request.language, request.sessionPath };
        string key = NodeAdapter.Call<string>(identity,script,"Antigravity");
        if (key == "") return NodeAdapter.Call<object>(request,script,"Antigravity");
        if (key == null || key.Length != 64 || key.Any(c => !Uri.IsHexDigit(c))) throw new IOException("Invalid preview revision.");
        return GetOrCreate(key,request.offset ?? 0,request.omitNavigation,accept =>
            NodeAdapter.Stream(new { action = "streamPreview", request.provider, request.id, request.home, request.projectId,
                request.language, request.sessionPath, revision = key },script,accept),
            () => key == NodeAdapter.Call<string>(identity,script,"Antigravity"));
    }
    private static object GetOrCreate(string key, int offset, bool omitNavigation, Action<Action<Message>> streamMessages, Func<bool> stillCurrent = null)
    {
        if (offset < 0) throw new InvalidDataException("Invalid preview offset.");
        Directory.CreateDirectory(Root);
        using var mutex = new Mutex(false, "Local\\CcmPreview-" + key);
        bool acquired, waited = false;
        try {
            acquired = mutex.WaitOne(0);
            if (!acquired) { waited = true; acquired = mutex.WaitOne(TimeSpan.FromSeconds(85)); }
        }
        catch (AbandonedMutexException) { acquired = true; }
        if (!acquired) throw new IOException("Conversation is still being read. Please retry.");
        string temporary = Path.Combine(Root, key + "." + Guid.NewGuid().ToString("N"));
        try
        {
            if (waited && stillCurrent != null && !stillCurrent()) throw new IOException("Conversation changed while waiting. Please reopen it.");
            object cached = Read(key, offset, omitNavigation);
            if (cached != null) return cached;
            Index index = new Index();
            var page = new List<Message>(20);
            var serializer = JsonSerialization.NewSerializer();
            Navigation current = null;
            using (FileStream output = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            using (BinaryWriter writer = new BinaryWriter(output, Encoding.UTF8))
            {
                streamMessages(message =>
                {
                    if (message.role == "user")
                    {
                        current = new Navigation { index = index.offsets.Count, number = index.navigation.Count + 1, question = Compact(message.text, 180), answer = "" };
                        index.navigation.Add(current);
                    }
                    else if (message.role == "assistant" && current != null && string.IsNullOrEmpty(current.answer)) current.answer = Compact(message.text, 300);
                    index.offsets.Add(output.Position);
                    if (message.text.Length > 100000) message.text = message.text.Substring(0,100000);
                    if (index.offsets.Count > offset && page.Count < 20) page.Add(message);
                    writer.Write(serializer.Serialize(message));
                });
                foreach (long position in index.offsets) writer.Write(position);
                writer.Write(index.offsets.Count);
                writer.Write(OffsetMagic);
            }
            string body = Path.Combine(Root, key + ".bin"), metadata = Path.Combine(Root, key + ".json");
            File.Delete(metadata);
            File.Delete(body);
            File.Move(temporary, body);
            File.WriteAllText(temporary, serializer.Serialize(index), new UTF8Encoding(false));
            File.Move(temporary, metadata);
            Trim(key);
            return Page(key, offset, page, index.offsets.Count,
                omitNavigation && offset > 0 ? new List<Navigation>() : index.navigation, false);
        }
        finally { if (File.Exists(temporary)) File.Delete(temporary); mutex.ReleaseMutex(); }
    }
    private static string Compact(string value, int length)
    {
        string text = System.Text.RegularExpressions.Regex.Replace(value ?? "", @"\s+", " ").Trim();
        return text.Length > length ? text.Substring(0, length) + "…" : text;
    }
    private static void Trim(string keep)
    {
        try
        {
            long size = 0;
            foreach (var index in new DirectoryInfo(Root).GetFiles("*.json").OrderByDescending(f => f.LastAccessTimeUtc))
            {
                string key = Path.GetFileNameWithoutExtension(index.Name), body = Path.Combine(Root, key + ".bin");
                long bytes = index.Length + (File.Exists(body) ? new FileInfo(body).Length : 0);
                size += bytes;
                if (key != keep && (size > 512L * 1024 * 1024 || index.LastWriteTimeUtc < DateTime.UtcNow.AddHours(-24)))
                { index.Delete(); File.Delete(body); }
            }
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }
}
