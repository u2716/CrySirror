// SPDX-License-Identifier: MPL-2.0
using System;
using System.Collections.Generic;

public static class DelegateKeys {
    private static int trace;
    private static void RecordStatic(object _) { trace = trace * 10 + 9; }

    private sealed class Listener {
        private readonly int digit;
        public Listener(int digit) { this.digit = digit; }
        public void Record(object _) { trace = trace * 10 + digit; }
        // Delegate targets use reference identity even when value equality
        // would merge two listeners.
        public override bool Equals(object obj) { return obj is Listener; }
        public override int GetHashCode() { return 1; }
    }

    private delegate void Callback(object arg);

    // A common UI subscription pattern. Removing a handler builds a fresh
    // delegate and must find the previously registered linked-list node.
    private sealed class Events {
        private readonly LinkedList<Action<object>> handlers = new LinkedList<Action<object>>();
        private readonly Dictionary<Action<object>, LinkedListNode<Action<object>>> nodes =
            new Dictionary<Action<object>, LinkedListNode<Action<object>>>();

        public event Action<object> Changed {
            add {
                if (!nodes.ContainsKey(value)) nodes.Add(value, handlers.AddLast(value));
            }
            remove {
                LinkedListNode<Action<object>> node;
                if (nodes.TryGetValue(value, out node)) {
                    nodes.Remove(value);
                    handlers.Remove(node);
                }
            }
        }
        public int Fire() {
            trace = 0;
            for (var node = handlers.First; node != null; node = node.Next) node.Value(null);
            return trace;
        }
    }

    // During Invoke even the current node's owner can change. The next read
    // must use the new links, including the head of its new list.
    private sealed class ChangingEvents {
        readonly LinkedList<Action<object>> entries = new LinkedList<Action<object>>();
        readonly LinkedList<Action<object>> other = new LinkedList<Action<object>>();
        readonly LinkedListNode<Action<object>> head, middle, tail;
        int edit;
        public ChangingEvents() {
            head = entries.AddLast(First);
            middle = entries.AddLast(Second);
            tail = entries.AddLast(Third);
        }
        void First(object arg) {
            trace = trace * 10 + 1;
            switch (edit) {
                case 1: entries.Remove(middle); break;
                case 2: tail.Value = RecordStatic; break;
                case 3: entries.AddLast(middle); break;
                case 4: entries.Remove(head); break;
                case 5:
                    entries.Remove(head);
                    other.AddLast(head);
                    other.AddLast(Third);
                    break;
            }
        }
        void Second(object arg) { trace = trace * 10 + 2; }
        void Third(object arg) { trace = trace * 10 + 3; }
        int Walk(int operation) {
            edit = operation;
            trace = 0;
            int steps = 0;
            for (var p = entries.First; p != null; p = p.Next) {
                if (++steps > 6) return -1;
                p.Value(null);
            }
            return trace;
        }
        public bool Check() {
            for (int i = 0; i < 4; i++) if (Walk(0) != 123) return false;
            if (Walk(1) != 13 || Walk(2) != 19 || Walk(3) != 192 || Walk(4) != 1) return false;
            if (head.Next != null || head.Value == null || Walk(0) != 92) return false;
            entries.RemoveFirst();
            entries.RemoveFirst();
            entries.AddLast(head);
            return Walk(5) == 13 && Walk(0) == 0;
        }
    }

    private struct Pair { public int X; public object Tag; }
    static T Read<T>(LinkedListNode<T> n) { return n.Value; }
    static LinkedListNode<T> Next<T>(LinkedListNode<T> n) { return n.Next; }
    static bool CheckValues() {
        var list = new LinkedList<Pair>();
        var node = list.AddLast(new Pair());
        for (int i = 0; i < 6; i++) {
            object tag = new object();
            node.Value = new Pair { X = i, Tag = tag };
            var copy = Read(node);
            if (copy.X != i || !object.ReferenceEquals(copy.Tag, tag) || Next(node) != null) return false;
            copy.X = -1;
            if (Read(node).X != i) return false;
        }
        try { Read<Pair>(null); return false; } catch (NullReferenceException) {}
        try { Next<Pair>(null); return false; } catch (NullReferenceException) {}
        return true;
    }

    public static int Main() {
        var first = new Listener(1);
        var second = new Listener(2);
        var a = new Action<object>(first.Record);
        var copy = new Action<object>(first.Record);
        var b = new Action<object>(second.Record);
        var s = new Action<object>(RecordStatic);
        var otherStatic = new Action<object>(RecordStatic);
        if (object.ReferenceEquals(a, copy) || a != copy || a == b) return 1;
        if (a.GetHashCode() != copy.GetHashCode() || s.GetHashCode() != otherStatic.GetHashCode()) return 2;
        var keys = new Dictionary<Action<object>, int>();
        keys.Add(a, 1);
        keys.Add(b, 2);
        keys.Add(s, 3);
        keys.Add(a + b, 4);
        keys.Add(b + a, 5);
        keys.Add(a + a, 6);
        if (keys[copy] != 1 || keys[new Action<object>(second.Record)] != 2 || keys[otherStatic] != 3) return 3;
        if (keys[copy + b] != 4 || keys[b + copy] != 5 || keys[copy + copy] != 6) return 4;
        if ((a + b).GetHashCode() != (copy + b).GetHashCode()) return 5;
        var repeated = a + b + copy;
        repeated -= new Action<object>(first.Record);
        if (keys[repeated] != 4 || !keys.Remove(copy) || keys.ContainsKey(a) || keys.Count != 5) return 6;

        var custom = new Dictionary<Callback, int>();
        custom.Add(new Callback(first.Record), 7);
        if (!custom.Remove(new Callback(first.Record)) || custom.Count != 0) return 7;

        var events = new Events();
        events.Changed += a;
        events.Changed += b;
        events.Changed += copy;
        events.Changed += s;
        if (events.Fire() != 129) return 8;
        events.Changed -= new Action<object>(first.Record);
        events.Changed -= new Action<object>(first.Record);
        if (events.Fire() != 29) return 9;
        events.Changed -= otherStatic;
        events.Changed += new Action<object>(first.Record);
        if (events.Fire() != 21) return 10;
        events.Changed -= new Action<object>(first.Record);
        events.Changed -= new Action<object>(second.Record);
        if (events.Fire() != 0) return 11;
        if (!new ChangingEvents().Check()) return 12;
        if (!CheckValues()) return 13;
        return 0;
    }
}
