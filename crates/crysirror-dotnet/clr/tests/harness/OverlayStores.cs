// SPDX-License-Identifier: MPL-2.0
using System;
using System.Runtime.InteropServices;

public static class OverlayStores
{
    [StructLayout(LayoutKind.Explicit)]
    struct Word
    {
        [FieldOffset(0)] public int All;
        [FieldOffset(0)] public byte Low;
        [FieldOffset(1)] public byte Middle;
        [FieldOffset(2)] public short High;

        public Word(byte a, byte b, short c)
        {
            All = 0;
            Low = a;
            Middle = b;
            High = c;
        }

        public void Patch(int n, byte b)
        {
            All = n;
            Middle = b;
            Low = 42;
        }
    }

    class Container
    {
        public Word A, B;
        public Container() { Reset(); }
        public void Reset()
        {
            A = new Word(3, 4, -5);
            B = new Word(6, 7, 8);
        }
    }

    public static void Main()
    {
        int checksum = 0;
        for (int i = 0; i < 12; ++i)
        {
            var pair = new Container();
            Word local = pair.A;
            local.Patch(-123456789 + i, (byte)i);
            checksum = unchecked(checksum * 31 + pair.A.All + pair.B.All);
            checksum = unchecked(checksum * 31 + local.All + local.High + local.Middle);
            pair.B.Patch(i, 1);
            checksum ^= pair.B.All;
            var copy = new Word(99, 1, -9);
            copy.Middle = 7;
            checksum ^= copy.All;
        }
        Console.WriteLine(checksum);
    }
}
