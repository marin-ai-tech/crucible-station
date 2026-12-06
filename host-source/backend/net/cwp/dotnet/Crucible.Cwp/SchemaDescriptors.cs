namespace Crucible.Cwp.Generated
{
    using System;

    public readonly struct FieldDescriptor
    {
        public string Name { get; }
        public byte Index { get; }
        public byte Kind { get; }
        public byte Bits { get; }
        public uint Scale { get; }

        public FieldDescriptor(string name, byte index, byte kind, byte bits, uint scale)
        {
            Name = name;
            Index = index;
            Kind = kind;
            Bits = bits;
            Scale = scale;
        }
    }

    public readonly struct TypeDescriptor
    {
        public string FullName { get; }
        public uint Id { get; }
        // Null for components, or the wire channel number for messages.
        public byte? Channel { get; }
        public ReadOnlySpan<FieldDescriptor> Fields => fields;
        private readonly FieldDescriptor[] fields;

        public TypeDescriptor(string fullName, uint id, byte? channel, ReadOnlySpan<FieldDescriptor> fields)
        {
            FullName = fullName;
            Id = id;
            Channel = channel;
            this.fields = fields.ToArray();
        }
    }

    public readonly struct ExtensionDescriptor
    {
        public string Name { get; }
        public ushort Major { get; }
        public ushort Minor { get; }
        public bool Required { get; }
        public ulong Fingerprint { get; }
        public ReadOnlySpan<TypeDescriptor> Types => types;
        private readonly TypeDescriptor[] types;

        public ExtensionDescriptor(string name, ushort major, ushort minor, bool required,
            ulong fingerprint, ReadOnlySpan<TypeDescriptor> types)
        {
            Name = name;
            Major = major;
            Minor = minor;
            Required = required;
            Fingerprint = fingerprint;
            this.types = types.ToArray();
        }
    }
}
