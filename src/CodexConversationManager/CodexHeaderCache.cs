using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.IO;
using System.Security.Cryptography;

namespace CodexConversationManager;

// Reuse only the scalar metadata needed to rebuild a catalog row. Never cache a
// raw header, instructions, first user message, title, or an opaque source object.
// The execution path constructs its own fresh graph with disk caching disabled.
internal sealed class CodexHeaderCache
{
    private static readonly string[] Keys = {
        "id", "session_id", "thread_id", "thread_source", "parent_thread_id",
        "source", "cwd", "model_provider", "cli_version", "timestamp",
        "history_mode", ConversationLineage.OriginThreadIdKey
    };
    private const string BaseThread = "history_base.thread_id";
    private readonly CodexSessionIndex index;
    private readonly ConcurrentDictionary<string, byte> observed = new(StringComparer.Ordinal);
    [ThreadStatic] private static byte[] scratch;

    private CodexHeaderCache(CodexSessionIndex index) { this.index = index; }

    internal static CodexHeaderCache Open(string home)
    {
        var storage = CodexSessionIndex.Open(home);
        return storage == null ? null : new CodexHeaderCache(storage);
    }

    internal void Save() => index.Save(observed.Keys);

    internal bool TryRead(string path, ConversationStorage.DeletionHeaders headers,
        out Dictionary<string, object> payload, ConversationStorage.DeletionHeaders.HeaderInput decoded = null)
    {
        payload = null;
        if (headers != null && !headers.AllowDiskCache) return false;
        if (!index.TryGet(path, out var row) || row.Fields == null || row.Count <= 0 ||
            row.Count > row.Size || row.Count > 4 * 1024 * 1024) return false;
        try
        {
            // Read and hash every byte consumed by the original decoder. A size
            // or timestamp match is never evidence that the identity is current.
            using var fresh = decoded == null ? new ConversationStorage.DeletionHeaders.HeaderInput(path) : null;
            var raw = decoded ?? fresh;
            if (raw.Size != row.Size || (decoded != null && raw.Count != row.Count)) return false;
            var buffer = scratch ??= new byte[65536];
            while (raw.Count < row.Count)
                if (raw.Read(buffer, 0, (int)Math.Min(buffer.Length, row.Count - raw.Count)) == 0)
                    return false;
            if (raw.Finish() != row.Hash) return false;
            var projection = new Dictionary<string, object>(StringComparer.Ordinal);
            foreach (string key in Keys)
                if (row.Fields.TryGetValue(key, out var value)) projection.Add(key, value);
            if (row.Fields.TryGetValue(BaseThread, out var baseId))
                projection["history_base"] = new Dictionary<string, object> { ["thread_id"] = baseId };
            if (!projection.TryGetValue("id", out var id) || !Guid.TryParse(id as string, out _)) return false;
            if (headers != null)
                headers.Remember(path, row.Size, row.Count, row.Hash,
                    TargetedThreadIndexer.DeletionIdentity(path, null, projection));
            payload = projection;
            observed[path] = 0;
            return true;
        }
        catch (Exception e) when (e is IOException || e is UnauthorizedAccessException ||
            e is InvalidDataException || e is ArgumentException || e is CryptographicException)
        {
            return false;
        }
    }

    internal void Record(string path, ConversationStorage.DeletionHeaders.HeaderInput raw,
        string line, Dictionary<string, object> payload, ConversationStorage.DeletionHeaders headers)
    {
        string hash = raw.Finish();
        if (headers != null)
            headers.Remember(path, raw.Size, raw.Count, hash,
                TargetedThreadIndexer.DeletionIdentity(path, line, payload));
        if (raw.Count > 4 * 1024 * 1024 || !payload.TryGetValue("id", out var id) ||
            !Guid.TryParse(id as string, out _)) return;
        var fields = new Dictionary<string, string>(StringComparer.Ordinal);
        foreach (string key in Keys)
        {
            if (!payload.TryGetValue(key, out var value) || value == null) continue;
            if (!(value is string scalar) || scalar.Length > (key == "cwd" ? 4096 : 256)) return;
            fields.Add(key, scalar);
        }
        if (payload.TryGetValue("history_base", out var history) && history != null)
        {
            if (!(history is Dictionary<string, object> reference) ||
                !reference.TryGetValue("thread_id", out var baseId) || !(baseId is string text) ||
                !Guid.TryParse(text, out _)) return;
            fields[BaseThread] = text;
        }
        index.Put(path, new CodexSessionIndex.Entry { Size = raw.Size, Count = raw.Count, Hash = hash, Fields = fields });
        observed[path] = 0;
    }
}
