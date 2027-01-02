import io.netty.buffer.ByteBuf;
import io.netty.buffer.Unpooled;
import io.netty.channel.embedded.EmbeddedChannel;
import java.io.DataInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.net.Socket;
import java.util.ArrayList;
import java.util.BitSet;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.function.Function;
import java.util.function.Predicate;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.LayeredRegistryAccess;
import net.minecraft.core.Registry;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.RegistrySynchronization;
import net.minecraft.core.SectionPos;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.nbt.NbtOps;
import net.minecraft.network.CompressionDecoder;
import net.minecraft.network.CompressionEncoder;
import net.minecraft.network.FriendlyByteBuf;
import net.minecraft.network.ProtocolInfo;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.VarInt;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.common.*;
import net.minecraft.network.protocol.configuration.*;
import net.minecraft.network.protocol.game.*;
import net.minecraft.network.protocol.handshake.*;
import net.minecraft.network.protocol.login.*;
import net.minecraft.network.protocol.ping.*;
import net.minecraft.network.protocol.status.*;
import net.minecraft.resources.RegistryDataLoader;
import net.minecraft.resources.RegistryDataLoader.NetworkedRegistryData;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.RegistryLayer;
import net.minecraft.server.level.ClientInformation;
import net.minecraft.server.packs.PackType;
import net.minecraft.server.packs.repository.KnownPack;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.server.packs.resources.MultiPackResourceManager;
import net.minecraft.tags.TagLoader;
import net.minecraft.tags.TagNetworkSerialization;
import net.minecraft.tags.TagNetworkSerialization.NetworkPayload;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.BlockGetter;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.LevelHeightAccessor;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.*;
import net.minecraft.world.level.levelgen.Heightmap;
import net.minecraft.world.level.lighting.LevelLightEngine;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.Vec3;

/**
 * Joins a running sw-minecraft server and reads everything it sends with the official 26.4.1 codecs.
 * Unlike the azalea bots, this shares no code with the server. See README.md for how to run it.
 */
public class OfficialCodecCheck {
    static final int MIN_Y = -64, HEIGHT = 384, SECTIONS = HEIGHT / 16;
    static ClientInformation options;
    static MultiPackResourceManager resources;
    static LayeredRegistryAccess<RegistryLayer> official;

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        options = withViewDistance(ClientInformation.createDefault(), 12);
        resources = new MultiPackResourceManager(
            PackType.SERVER_DATA, List.of(ServerPacksSource.createVanillaPackSource().fullResources()));
        official = loadOfficialRegistries();
        BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(official.compositeAccess())
            .forEach(components -> components.apply());
        String host = args[0];
        int port = Integer.parseInt(args[1]);

        checkStatus(new Client(host, port, "Status"));
        Client withoutPack = new Client(host, port, "NoPack");
        try {
            withoutPack.join(List.of());
            throw new AssertionError("a client without the vanilla pack should be refused");
        } catch (Kicked e) {
            pass("refused without the vanilla pack: " + e.getMessage());
        }

        Client a = new Client(host, port, "OfficialA");
        a.join(List.of(KnownPack.vanilla("core")));
        a.enterWorld();
        a.checkChunks();
        Client b = new Client(host, port, "OfficialB");
        b.join(List.of(KnownPack.vanilla("core")));
        b.enterWorld();
        checkPlayersSeeEachOther(a, b);
        checkBlocks(a, b);
        checkGameplay(a, b);
        checkWalk(b);
        checkRain(b);
        b.socket.close();
        a.await(ClientboundRemoveEntitiesPacket.class, p -> p.entityIds().contains(b.entityId));
        a.await(ClientboundPlayerInfoRemovePacket.class, p -> true);
        a.socket.close();

        Client idle = new Client(host, port, "Idle");
        idle.join(List.of(KnownPack.vanilla("core")));
        idle.enterWorld();
        // The second is only sent if the answer to the first was understood.
        idle.awaitUntil(() -> idle.keepAlives == 2);
        pass("answered two keep-alives");
        idle.socket.close();
        Bootstrap.realStdoutPrintln("ALL CHECKS PASSED. Packets read by A: " + a.seen);
        System.exit(0);
    }

    static class Kicked extends IOException {
        Kicked(ClientboundDisconnectPacket packet) { super(packet.reason().getString()); }
    }

    static void check(boolean ok, String what) {
        if (!ok) throw new AssertionError(what);
    }

    static void pass(String what) {
        Bootstrap.realStdoutPrintln("ok: " + what);
    }

    static ClientInformation withViewDistance(ClientInformation d, int chunks) {
        return new ClientInformation(d.language(), chunks, d.chatVisibility(), d.chatColors(),
            d.modelCustomisation(), d.mainHand(), d.textFilteringEnabled(), d.allowsListing(), d.particleStatus());
    }

    static LayeredRegistryAccess<RegistryLayer> loadOfficialRegistries() {
        var layers = RegistryLayer.createRegistryAccess();
        var tags = TagLoader.loadTagsForExistingRegistries(resources, layers.getLayer(RegistryLayer.STATIC));
        var lookups = TagLoader.buildUpdatedLookups(layers.getAccessForLoading(RegistryLayer.WORLD), tags);
        var world = RegistryDataLoader
            .load(resources, lookups, RegistryDataLoader.WORLD_REGISTRIES, Runnable::run).join();
        tags.forEach(Registry.PendingTags::apply);
        return layers.replaceFrom(RegistryLayer.WORLD, world);
    }

    static void checkStatus(Client client) throws IOException {
        client.send(new ClientIntentionPacket(SharedConstants.getProtocolVersion(), "localhost", 25565, ClientIntent.STATUS));
        client.inbound = StatusProtocols.CLIENTBOUND;
        client.outbound = StatusProtocols.SERVERBOUND;
        client.send(ServerboundStatusRequestPacket.INSTANCE);
        var status = ((ClientboundStatusResponsePacket) client.read()).status();
        check(status.version().orElseThrow().protocol() == SharedConstants.getProtocolVersion(), "status version " + status);
        client.send(new ServerboundPingRequestPacket(42));
        check(((ClientboundPongResponsePacket) client.read()).time() == 42, "pong");
        client.socket.close();
        pass("status: " + status);
    }

    static void checkPlayersSeeEachOther(Client a, Client b) throws IOException {
        a.await(ClientboundPlayerInfoUpdatePacket.class, p -> p.entries().size() == 1
            && p.entries().getFirst().profile().name().equals("OfficialB")
            && p.entries().getFirst().listed()
            && p.entries().getFirst().gameMode().isCreative());
        var add = a.await(ClientboundAddEntityPacket.class, p -> p.getId() == b.entityId);
        check(add.getX() == b.pos.x && add.getY() == b.pos.y && add.getZ() == b.pos.z, "entity position");
        check(add.getYRot() == 90, "entity rotation " + add.getYRot());
        b.send(new ServerboundMovePlayerPacket.Rot(45, 10, true, false));
        a.await(ClientboundEntityPositionSyncPacket.class, p -> p.id() == b.entityId && p.yRot() == 45 && p.xRot() == 10);
        b.send(new ServerboundMovePlayerPacket.StatusOnly(false, false));
        a.await(ClientboundEntityPositionSyncPacket.class, p -> p.id() == b.entityId && !p.onGround());
        b.send(new ServerboundMovePlayerPacket.PosRot(b.pos, 90, 0, true, false));
        a.await(ClientboundEntityPositionSyncPacket.class, p -> p.yRot() == 90 && p.onGround());
        b.move(b.pos.add(0.25, 0, 0));
        var sync = a.await(ClientboundEntityPositionSyncPacket.class, p -> p.id() == b.entityId);
        check(sync.position().endPosition().equals(b.pos), "synced position");
        a.await(ClientboundRotateHeadPacket.class, p -> true);
        pass("players appear to each other and move");
    }

    static void checkBlocks(Client a, Client b) throws IOException {
        BlockPos broken = new BlockPos(1562, -61, 2304);
        b.send(new ServerboundPlayerActionPacket(
            ServerboundPlayerActionPacket.Action.START_DESTROY_BLOCK, broken, Direction.UP, 7));
        BlockPos floor = new BlockPos(1562, -61, 2306);
        b.send(new ServerboundSetCarriedItemPacket(3));
        b.send(new ServerboundSetCreativeModeSlotPacket(39, new ItemStack(Items.GLASS)));
        b.send(new ServerboundSetCarriedItemPacket(0));
        b.send(new ServerboundSetCreativeModeSlotPacket(36, new ItemStack(Items.STONE)));
        b.send(new ServerboundUseItemOnPacket(InteractionHand.MAIN_HAND,
            new BlockHitResult(Vec3.atCenterOf(floor), Direction.UP, floor, false), 8));
        for (Client client : List.of(a, b)) {
            client.await(ClientboundBlockUpdatePacket.class,
                p -> p.getPos().equals(broken) && p.getBlockState() == Blocks.AIR.defaultBlockState());
            client.await(ClientboundBlockUpdatePacket.class, p -> p.getPos().equals(floor.above())
                && p.getBlockState() == Blocks.STONE.defaultBlockState());
        }
        b.await(ClientboundBlockChangedAckPacket.class, p -> p.sequence() == 8);
        pass("breaking and placing");
    }

    static void place(Client client, net.minecraft.world.item.Item item, BlockPos floor, int sequence) throws IOException {
        client.send(new ServerboundSetCreativeModeSlotPacket(36, new ItemStack(item)));
        client.send(new ServerboundUseItemOnPacket(InteractionHand.MAIN_HAND,
            new BlockHitResult(Vec3.atCenterOf(floor), Direction.UP, floor, false), sequence));
    }

    static ClientboundAddEntityPacket awaitEntity(Client client, String type) throws IOException {
        return client.await(ClientboundAddEntityPacket.class,
            p -> BuiltInRegistries.ENTITY_TYPE.getKey(p.getType()).getPath().equals(type));
    }

    static void awaitRemoval(Client client, ClientboundAddEntityPacket entity) throws IOException {
        client.await(ClientboundRemoveEntitiesPacket.class, p -> p.entityIds().contains(entity.getId()));
    }

    /** What b does, as a sees it. */
    static void checkGameplay(Client a, Client b) throws IOException {
        BlockPos floor = new BlockPos(1564, -61, 2300);
        place(b, Items.REDSTONE, floor, 20);
        a.await(ClientboundBlockUpdatePacket.class, p -> p.getPos().equals(floor.above())
            && p.getBlockState().toString().contains("east=side,north=side,power=0,south=side,west=side"));
        place(b, Items.SAND, floor.south(3), 21);
        place(b, Items.SAND, floor.south(3).above(), 22);
        b.send(new ServerboundPlayerActionPacket(
            ServerboundPlayerActionPacket.Action.START_DESTROY_BLOCK, floor.south(3).above(), Direction.UP, 23));
        var sand = awaitEntity(a, "falling_block");
        check(Block.stateById(sand.getData()) == Blocks.SAND.defaultBlockState(), "falling sand " + sand.getData());
        awaitRemoval(a, sand);
        place(b, Items.TNT, floor.east(), 26);
        place(b, Items.REDSTONE_BLOCK, floor.west(), 27);
        awaitRemoval(a, awaitEntity(a, "tnt"));
        a.await(ClientboundBlockUpdatePacket.class, p -> p.getPos().equals(floor.east()) && p.getBlockState().isAir());
        b.send(new ServerboundSetCreativeModeSlotPacket(36, new ItemStack(Items.BOW)));
        b.send(new ServerboundUseItemPacket(InteractionHand.MAIN_HAND, 25, 90, 0));
        try { Thread.sleep(1100); } catch (InterruptedException e) { throw new IOException(e); }
        b.send(new ServerboundPlayerActionPacket(
            ServerboundPlayerActionPacket.Action.RELEASE_USE_ITEM, BlockPos.ZERO, Direction.DOWN, 0));
        var arrow = awaitEntity(a, "arrow");
        check(arrow.getMovement().x < -2.5 && Math.abs(arrow.getMovement().z) < 0.1, "arrow " + arrow.getMovement());
        check(Math.abs(arrow.getYRot() + 90) < 2, "arrow rotation " + arrow.getYRot());
        a.await(ClientboundEntityPositionSyncPacket.class, p -> p.id() == arrow.getId());
        a.await(ClientboundSetEntityMotionPacket.class, p -> p.id() == arrow.getId());

        // Last, since it washes redstone away.
        place(b, Items.WATER_BUCKET, floor.south(6), 24);
        a.await(ClientboundBlockUpdatePacket.class, p -> p.getBlockState().getFluidState().getAmount() == 6);
        pass("redstone, falling sand, water, an arrow and TNT");
    }

    /** With the default seed, it rains in shard 3 when the server starts. */
    static void checkRain(Client b) throws IOException {
        b.await(ClientboundGameEventPacket.class, p -> p.getEvent() == ClientboundGameEventPacket.START_RAINING);
        b.await(ClientboundGameEventPacket.class,
            p -> p.getEvent() == ClientboundGameEventPacket.RAIN_LEVEL_CHANGE && p.getParam() > 0.5);
        pass("rain");
    }

    /** Walks into another shard and far enough to swap every chunk in view, answering keep-alives. */
    static void checkWalk(Client b) throws IOException {
        double goal = b.pos.x - 400;
        while (b.pos.x > goal) {
            b.move(b.pos.add(-1, 0, 0));
            b.send(new ServerboundPingRequestPacket((long) b.pos.x));
            b.await(ClientboundPongResponsePacket.class, p -> true);
            try { Thread.sleep(20); } catch (InterruptedException e) { throw new IOException(e); }
        }
        ChunkPos here = new ChunkPos((int) Math.floor(b.pos.x) >> 4, (int) Math.floor(b.pos.z) >> 4);
        b.awaitUntil(() -> b.chunks.containsKey(here));
        b.awaitShard(3);
        // On joining, when the loading screen closed, and after the border.
        check(b.seen.get("ClientboundSetActionBarTextPacket") == 3, "action bar texts " + b.seen);
        check(b.teleports == 1, "no correction while walking, got " + b.teleports);
        check(b.seen.containsKey("ClientboundForgetLevelChunkPacket"), "chunks were unloaded");
        b.checkChunks();
        pass("walked 400 blocks into shard 3, to " + b.pos + ", keep-alives answered: " + b.keepAlives);
    }

    static class Client {
        final Socket socket;
        final DataInputStream in;
        final String name;
        final Map<String, Integer> seen = new TreeMap<>();
        final Map<ChunkPos, ClientboundLevelChunkWithLightPacket> chunks = new HashMap<>();
        final List<Packet<?>> unread = new ArrayList<>();
        ProtocolInfo<?> inbound = LoginProtocols.CLIENTBOUND;
        ProtocolInfo<?> outbound = HandshakeProtocols.SERVERBOUND;
        /** Null until the login is over. */
        EmbeddedChannel decompress, compress;
        int compressedFrames;
        RegistryAccess registries;
        int entityId, teleports, keepAlives;
        Vec3 pos;

        Client(String host, int port, String name) throws IOException {
            socket = new Socket(host, port);
            socket.setSoTimeout(20_000);
            in = new DataInputStream(new java.io.BufferedInputStream(socket.getInputStream()));
            this.name = name;
        }

        @SuppressWarnings({"unchecked", "rawtypes"})
        void send(Packet<?> packet) throws IOException {
            ByteBuf body = Unpooled.buffer();
            ((net.minecraft.network.codec.StreamCodec) outbound.codec()).encode(body, packet);
            if (compress != null) {
                compress.writeOutbound(body);
                body = compress.readOutbound();
            }
            ByteBuf frame = Unpooled.buffer();
            VarInt.write(frame, body.readableBytes());
            frame.writeBytes(body);
            socket.getOutputStream().write(frame.array(), 0, frame.readableBytes());
        }

        Packet<?> read() throws IOException {
            int length = 0;
            for (int shift = 0; ; shift += 7) {
                int b = in.read();
                if (b < 0) throw new EOFException(name + " was disconnected");
                length |= (b & 0x7f) << shift;
                if ((b & 0x80) == 0) break;
            }
            ByteBuf frame = Unpooled.wrappedBuffer(in.readNBytes(length));
            if (decompress != null) {
                if (VarInt.read(frame.duplicate()) > 0) compressedFrames++;
                decompress.writeInbound(frame);
                frame = decompress.readInbound();
            }
            int id = VarInt.read(frame.duplicate());
            Packet<?> packet;
            try {
                packet = (Packet<?>) inbound.codec().decode(frame);
            } catch (RuntimeException e) {
                throw new AssertionError("packet " + id + " in " + inbound.id() + " does not decode", e);
            }
            // The official client disconnects on this too.
            check(!frame.isReadable(), frame.readableBytes() + " extra bytes after " + packet.type());
            seen.merge(packet.getClass().getSimpleName(), 1, Integer::sum);
            return packet;
        }

        void join(List<KnownPack> packs) throws IOException {
            send(new ClientIntentionPacket(SharedConstants.getProtocolVersion(), "localhost", 25565, ClientIntent.LOGIN));
            outbound = LoginProtocols.SERVERBOUND;
            send(new ServerboundHelloPacket(name, new java.util.UUID(0, 0)));
            int threshold = ((ClientboundSetupCompressionPacket) read()).compressionThreshold();
            var finished = (ClientboundLoginFinishedPacket) read();
            check(ConnectionOptionsPacket.isCompression(finished.options()), "compression is on");
            check(!ConnectionOptionsPacket.isEncryption(finished.options()), "encryption is off");
            var uuid = net.minecraft.core.UUIDUtil.createOfflinePlayerUUID(name);
            check(finished.gameProfile().id().equals(uuid), "offline uuid");
            send(ServerboundLoginAcknowledgedPacket.INSTANCE);
            decompress = new EmbeddedChannel(new CompressionDecoder(threshold, true));
            compress = new EmbeddedChannel(new CompressionEncoder(threshold));
            inbound = ConfigurationProtocols.CLIENTBOUND;
            outbound = ConfigurationProtocols.SERVERBOUND;
            send(new ServerboundClientInformationPacket(options));

            Map<ResourceKey<? extends Registry<?>>, List<RegistrySynchronization.PackedRegistryEntry>> entries = new HashMap<>();
            Map<ResourceKey<? extends Registry<?>>, NetworkPayload> tags = null;
            while (true) {
                switch (read()) {
                    case ClientboundSelectKnownPacks p -> {
                        check(p.knownPacks().equals(List.of(KnownPack.vanilla("core"))), "offered packs");
                        send(new ServerboundSelectKnownPacks(packs));
                    }
                    case ClientboundRegistryDataPacket p -> entries.put(p.registry(), p.entries());
                    case ClientboundUpdateTagsPacket p -> tags = p.tags();
                    case ClientboundFinishConfigurationPacket p -> {
                        compareWithOfficial(entries, tags, Set.copyOf(packs));
                        registries = loadLikeAClient(entries, tags);
                        send(ServerboundFinishConfigurationPacket.INSTANCE);
                        Function<ByteBuf, RegistryFriendlyByteBuf> decorator = RegistryFriendlyByteBuf.decorator(registries);
                        inbound = GameProtocols.CLIENTBOUND_TEMPLATE.bind(decorator);
                        outbound = GameProtocols.SERVERBOUND_TEMPLATE.bind(decorator, new GameProtocols.Context() {
                            public boolean hasInfiniteMaterials() { return true; }
                            public boolean canUseCommandBlocks() { return false; }
                        });
                        return;
                    }
                    case ClientboundDisconnectPacket p -> throw new Kicked(p);
                    default -> {}
                }
            }
        }

        static void compareWithOfficial(
            Map<ResourceKey<? extends Registry<?>>, List<RegistrySynchronization.PackedRegistryEntry>> entries,
            Map<ResourceKey<? extends Registry<?>>, NetworkPayload> tags, Set<KnownPack> packs) {
            Map<ResourceKey<? extends Registry<?>>, List<RegistrySynchronization.PackedRegistryEntry>> expected = new HashMap<>();
            var access = official.compositeAccess();
            RegistrySynchronization.packRegistries(
                access.createSerializationContext(NbtOps.INSTANCE), access, packs, expected::put);
            List<String> differences = new ArrayList<>();
            var keys = new java.util.HashSet<>(expected.keySet());
            keys.addAll(entries.keySet());
            int count = 0;
            for (var key : keys) {
                var ours = entries.getOrDefault(key, List.of());
                var theirs = expected.getOrDefault(key, List.of());
                count += theirs.size();
                if (ours.equals(theirs)) continue;
                differences.add(key.identifier() + ": ours " + ours.size() + ", official " + theirs.size());
                for (int i = 0; i < Math.min(ours.size(), theirs.size()); i++) {
                    if (!ours.get(i).equals(theirs.get(i))) {
                        differences.add("  #" + i + "\n    ours     " + ours.get(i) + "\n    official " + theirs.get(i));
                        break;
                    }
                }
            }
            differences.forEach(d -> Bootstrap.realStdoutPrintln("DIFFERENT registry " + d));

            var officialTags = TagNetworkSerialization.serializeTagsToNetwork(official);
            int tagCount = 0, tagDifferences = 0;
            var tagKeys = new java.util.HashSet<>(officialTags.keySet());
            tagKeys.addAll(tags.keySet());
            for (var key : tagKeys) {
                var ours = tags.getOrDefault(key, NetworkPayload.EMPTY).tags();
                var theirs = officialTags.getOrDefault(key, NetworkPayload.EMPTY).tags();
                tagCount += theirs.size();
                var names = new java.util.TreeSet<>(theirs.keySet());
                names.addAll(ours.keySet());
                for (var name : names) {
                    var o = ours.get(name);
                    var t = theirs.get(name);
                    if (o == null || t == null || !Set.copyOf(o).equals(Set.copyOf(t))) {
                        tagDifferences++;
                        if (tagDifferences <= 20)
                            Bootstrap.realStdoutPrintln("DIFFERENT tag " + key.identifier() + " " + name + ": ours " + o + ", official " + t);
                    }
                }
            }
            check(differences.isEmpty() && tagDifferences == 0, "registries or tags differ, " + tagDifferences + " tags");
            pass(entries.size() + " registries with " + count + " entries and " + tagCount
                + " tags equal the official ones, known packs " + packs);
        }

        @SuppressWarnings({"unchecked", "rawtypes"})
        static RegistryAccess loadLikeAClient(
            Map<ResourceKey<? extends Registry<?>>, List<RegistrySynchronization.PackedRegistryEntry>> entries,
            Map<ResourceKey<? extends Registry<?>>, NetworkPayload> tags) {
            var layers = RegistryLayer.createRegistryAccess();
            var fixed = layers.getLayer(RegistryLayer.STATIC);
            Map<ResourceKey<? extends Registry<?>>, NetworkedRegistryData> data = new HashMap<>();
            entries.forEach((key, list) ->
                data.put(key, new NetworkedRegistryData(list, tags.getOrDefault(key, NetworkPayload.EMPTY))));
            List<Registry.PendingTags<?>> pending = new ArrayList<>();
            tags.forEach((key, payload) -> {
                if (data.containsKey(key)) return;
                Registry registry = fixed.lookupOrThrow((ResourceKey) key);
                pending.add(registry.prepareTagReload(payload.resolve(registry)));
            });
            var lookups = TagLoader.buildUpdatedLookups(fixed, pending);
            var loaded = RegistryDataLoader
                .load(data, resources, lookups, RegistryDataLoader.SYNCHRONIZED_REGISTRIES, Runnable::run).join();
            pass("the official loader accepts them");
            return layers.replaceFrom(RegistryLayer.WORLD, loaded).compositeAccess();
        }

        /** What a client does until its loading screen closes. */
        void enterWorld() throws IOException {
            var login = await(ClientboundLoginPacket.class, p -> true);
            entityId = login.playerId();
            check(login.commonPlayerSpawnInfo().gameType().isCreative(), "creative");
            check(login.commonPlayerSpawnInfo().dimensionType().value().height() == HEIGHT, "world height");
            check(login.commonPlayerSpawnInfo().dimensionType().value().minY() == MIN_Y, "world bottom");
            awaitUntil(() -> pos != null);
            await(ClientboundSetTimePacket.class, p -> p.clockUpdates().size() == 1);
            await(ClientboundInitializeBorderPacket.class,
                p -> p.getNewSize() == 4608 && p.getNewCenterX() == 2304 && p.getNewCenterZ() == 2304);
            await(ClientboundGameEventPacket.class, p -> p.getEvent() == ClientboundGameEventPacket.LEVEL_CHUNKS_LOAD_START);
            await(ClientboundChunkBatchFinishedPacket.class, p -> true);
            awaitShard(4);
            send(new ServerboundPlayerLoadedPacket());
            awaitShard(4);
            // The smaller of both view distances, plus the ring needed to draw the outermost chunks.
            int radius = Math.min(options.viewDistance(), login.chunkRadius()) + 1;
            awaitUntil(() -> chunks.size() == (2 * radius + 1) * (2 * radius + 1));
            pass(name + " entered the world at " + pos + " with " + chunks.size() + " chunks");
        }

        void awaitShard(int shard) throws IOException {
            await(ClientboundSetActionBarTextPacket.class, p -> p.text().getString().equals("Shard " + shard));
        }

        void move(Vec3 to) throws IOException {
            pos = to;
            send(new ServerboundMovePlayerPacket.Pos(to, true, false));
        }

        interface Condition { boolean holds(); }

        void awaitUntil(Condition condition) throws IOException {
            while (!condition.holds()) react(read());
        }

        /** Returns the first matching packet not returned before, reading more as needed. */
        <T extends Packet<?>> T await(Class<T> type, Predicate<T> wanted) throws IOException {
            for (int i = 0; ; i++) {
                while (i >= unread.size()) react(read());
                Packet<?> packet = unread.get(i);
                if (type.isInstance(packet) && wanted.test(type.cast(packet))) {
                    unread.remove(i);
                    return type.cast(packet);
                }
            }
        }

        void react(Packet<?> packet) throws IOException {
            switch (packet) {
                case ClientboundKeepAlivePacket p -> {
                    keepAlives++;
                    send(new ServerboundKeepAlivePacket(p.getId()));
                }
                case ClientboundPlayerPositionPacket p -> {
                    check(p.relatives().isEmpty(), "absolute teleport");
                    teleports++;
                    pos = p.change().position();
                    send(new ServerboundAcceptTeleportationPacket(p.id(), pos.x, pos.y, pos.z, p.change().yRot(), p.change().xRot()));
                }
                case ClientboundLevelChunkWithLightPacket p -> chunks.put(new ChunkPos(p.x(), p.z()), p);
                case ClientboundForgetLevelChunkPacket p ->
                    check(chunks.remove(p.pos()) != null, "unloaded a chunk that was never sent " + p.pos());
                case ClientboundChunkBatchFinishedPacket p -> {
                    send(new ServerboundChunkBatchReceivedPacket(20));
                    unread.add(p);
                }
                case ClientboundDisconnectPacket p -> throw new Kicked(p);
                default -> unread.add(packet);
            }
        }

        void checkChunks() {
            int sand = 0;
            for (var entry : chunks.entrySet()) sand += checkChunk(entry.getKey(), entry.getValue());
            pass(name + ": blocks, heightmaps and light of " + chunks.size() + " chunks are right, sand blocks: " + sand);
        }

        int checkChunk(ChunkPos at, ClientboundLevelChunkWithLightPacket packet) {
            var factory = PalettedContainerFactory.create(registries);
            var chunk = new ProtoChunk(at, UpgradeData.EMPTY, LevelHeightAccessor.create(MIN_Y, HEIGHT), factory, null);
            FriendlyByteBuf data = packet.chunkData().getReadBuffer();
            int sand = 0;
            for (LevelChunkSection section : chunk.getSections()) {
                section.read(data);
                int blocks = 0;
                for (int i = 0; i < 4096; i++) {
                    BlockState state = section.getBlockState(i & 15, i >> 8, i >> 4 & 15);
                    if (!state.isAir()) blocks++;
                    if (state.is(Blocks.SAND)) sand++;
                }
                check(section.hasOnlyAir() == (blocks == 0), "block count of " + at);
                check(section.getBiome(0, 0, 0).unwrapKey().orElseThrow().identifier().getPath().equals("plains"), "biome");
            }
            check(!data.isReadable(), data.readableBytes() + " bytes after the last section");
            checkSurface(at, chunk);

            // Let the game work out heightmaps and light from the blocks, and compare.
            var kinds = java.util.EnumSet.noneOf(Heightmap.Types.class);
            for (var kind : Heightmap.Types.values()) if (kind.sendToClient()) kinds.add(kind);
            check(packet.chunkData().getHeightmaps().keySet().equals(kinds), "heightmap kinds");
            Heightmap.primeHeightmaps(chunk, kinds);
            for (var kind : kinds) {
                check(java.util.Arrays.equals(chunk.getOrCreateHeightmapUnprimed(kind).getRawData(),
                    packet.chunkData().getHeightmaps().get(kind)), kind + " of " + at);
            }
            compareLight(at, packet.lightData(), officialLight(at, chunk));
            return sand;
        }

        void checkSurface(ChunkPos at, ProtoChunk chunk) {
            for (int x = 0; x < 16; x++) for (int z = 0; z < 16; z++) {
                int wx = at.x() * 16 + x, wz = at.z() * 16 + z;
                boolean border = wx % 1536 == 1535 || wx % 1536 == 0 || wz % 1536 == 1535 || wz % 1536 == 0;
                Block[] layers = {Blocks.BEDROCK, Blocks.DIRT, Blocks.DIRT, border ? Blocks.SAND : Blocks.GRASS_BLOCK, Blocks.AIR};
                for (int y = 0; y < layers.length; y++) {
                    var state = chunk.getBlockState(new BlockPos(wx, MIN_Y + y, wz));
                    check(state == layers[y].defaultBlockState(), state + " at " + wx + " " + (MIN_Y + y) + " " + wz);
                }
            }
        }

        /** Lights the chunk among eight copies of itself. */
        static ClientboundLightUpdatePacketData officialLight(ChunkPos at, ProtoChunk chunk) {
            chunk.initializeLightSources();
            var engine = new LevelLightEngine(new LightChunkGetter() {
                public LightChunk getChunkForLighting(int x, int z) {
                    return Math.abs(x - at.x()) <= 1 && Math.abs(z - at.z()) <= 1 ? chunk : null;
                }
                public BlockGetter getLevel() { return chunk; }
            }, true, true);
            for (int x = at.x() - 1; x <= at.x() + 1; x++) for (int z = at.z() - 1; z <= at.z() + 1; z++) {
                var pos = new ChunkPos(x, z);
                for (int i = 0; i < SECTIONS; i++)
                    engine.updateSectionStatus(SectionPos.of(pos, (MIN_Y >> 4) + i), chunk.getSections()[i].hasOnlyAir());
                engine.setLightEnabled(pos, true);
                engine.propagateLightSources(pos);
            }
            engine.runLightUpdates();
            return new ClientboundLightUpdatePacketData(at, engine, null, null);
        }

        static void compareLight(ChunkPos at, ClientboundLightUpdatePacketData ours, ClientboundLightUpdatePacketData theirs) {
            String masks = "\nours     " + describe(ours) + "\nofficial " + describe(theirs);
            check(ours.skyYMask().equals(theirs.skyYMask()), "sky light mask of " + at + masks);
            check(ours.emptySkyYMask().equals(theirs.emptySkyYMask()), "empty sky light mask of " + at + masks);
            check(ours.blockYMask().equals(theirs.blockYMask()), "block light mask of " + at + masks);
            check(ours.emptyBlockYMask().equals(theirs.emptyBlockYMask()), "empty block light mask of " + at + masks);
            check(ours.skyUpdates().size() == theirs.skyUpdates().size(), "sky light arrays of " + at);
            for (int i = 0; i < ours.skyUpdates().size(); i++)
                check(java.util.Arrays.equals(ours.skyUpdates().get(i), theirs.skyUpdates().get(i)), "sky light of " + at);
        }

        static String describe(ClientboundLightUpdatePacketData light) {
            return "sky " + light.skyYMask() + " dark " + light.emptySkyYMask()
                + " block " + light.blockYMask() + " no block light " + light.emptyBlockYMask();
        }
    }
}
