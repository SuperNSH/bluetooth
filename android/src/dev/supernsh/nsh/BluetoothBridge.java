package dev.supernsh.nsh;

import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothDevice;
import android.bluetooth.BluetoothGatt;
import android.bluetooth.BluetoothGattCallback;
import android.bluetooth.BluetoothGattCharacteristic;
import android.bluetooth.BluetoothGattDescriptor;
import android.bluetooth.BluetoothGattServer;
import android.bluetooth.BluetoothGattServerCallback;
import android.bluetooth.BluetoothGattService;
import android.bluetooth.BluetoothManager;
import android.bluetooth.BluetoothProfile;
import android.bluetooth.BluetoothStatusCodes;
import android.bluetooth.le.AdvertiseCallback;
import android.bluetooth.le.AdvertiseData;
import android.bluetooth.le.AdvertiseSettings;
import android.bluetooth.le.BluetoothLeAdvertiser;
import android.bluetooth.le.BluetoothLeScanner;
import android.bluetooth.le.ScanCallback;
import android.bluetooth.le.ScanFilter;
import android.bluetooth.le.ScanRecord;
import android.bluetooth.le.ScanResult;
import android.bluetooth.le.ScanSettings;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.location.LocationManager;
import android.os.Build;
import android.os.ParcelUuid;
import android.util.SparseArray;

import java.io.ByteArrayOutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.locks.ReentrantLock;

/**
 * Android BLE bridge for nsh-bluetooth (Central and Peripheral / GATT Server).
 * Loaded from android/nsh-bluetooth.jar via [package.metadata.nsh.android] libraries.
 */
public final class BluetoothBridge {
    private static final int OK = 0;
    private static final int ERR_BASE = 10_000;
    private static final int ERR_CANCELLED = ERR_BASE + 2;
    private static final int ERR_TIMEOUT = ERR_BASE + 3;
    private static final int ERR_INVALID_IDENTIFIERS = ERR_BASE + 5;
    private static final int ERR_UNSUPPORTED = ERR_BASE + 100;
    private static final int ERR_UNAUTHORIZED = ERR_BASE + 101;
    private static final int ERR_POWERED_OFF = ERR_BASE + 102;
    private static final int ERR_CONNECT_FAILED = ERR_BASE + 200;
    private static final int ERR_DISCONNECTED = ERR_BASE + 201;
    private static final int ERR_ALREADY_CONNECTED = ERR_BASE + 203;
    private static final int ERR_DEVICE_NOT_FOUND = ERR_BASE + 204;
    private static final int ERR_DEVICE_NOT_CONNECTED = ERR_BASE + 205;
    private static final int ERR_MTU_CHANGE_FAILED = ERR_BASE + 206;
    private static final int ERR_SERVICES_DISCOVERY_FAILED = ERR_BASE + 300;
    private static final int ERR_SERVICE_NOT_FOUND = ERR_BASE + 302;
    private static final int ERR_SERVICES_NOT_DISCOVERED = ERR_BASE + 303;
    private static final int ERR_CHAR_WRITE_FAILED = ERR_BASE + 401;
    private static final int ERR_CHAR_READ_FAILED = ERR_BASE + 402;
    private static final int ERR_CHAR_NOTIFY_FAILED = ERR_BASE + 403;
    private static final int ERR_CHAR_NOT_FOUND = ERR_BASE + 404;
    private static final int ERR_DESC_WRITE_FAILED = ERR_BASE + 501;
    private static final int ERR_DESC_READ_FAILED = ERR_BASE + 502;
    private static final int ERR_DESC_NOT_FOUND = ERR_BASE + 503;
    private static final int ERR_SCAN_START_FAILED = ERR_BASE + 600;
    private static final int ERR_LOCATION_DISABLED = ERR_BASE + 601;
    private static final int ERR_ADVERTISE_FAILED = ERR_BASE + 700;
    private static final int ERR_SERVER_FAILED = ERR_BASE + 701;

    private static final UUID CCCD_UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb");
    private static final long OP_TIMEOUT_MS = 25_000L;

    private static final Object INIT_LOCK = new Object();
    private static volatile Context appContext;
    private static volatile BluetoothManager bluetoothManager;
    private static volatile BluetoothAdapter bluetoothAdapter;
    private static volatile boolean receiverRegistered;

    private static final Object SCAN_LOCK = new Object();
    private static ScanCallback activeScanCallback;
    private static Set<String> scanDeviceFilter = Collections.emptySet();

    private static final ConcurrentHashMap<String, DeviceSession> sessions = new ConcurrentHashMap<>();

    private static final Object SERVER_LOCK = new Object();
    private static BluetoothGattServer gattServer;
    private static final ConcurrentHashMap<String, byte[]> serverValues = new ConcurrentHashMap<>();
    private static final ConcurrentHashMap<String, byte[]> serverDescriptorValues =
            new ConcurrentHashMap<>();
    private static final ConcurrentHashMap<String, PreparedWrite> preparedWrites =
            new ConcurrentHashMap<>();
    private static final long NOTIFY_TIMEOUT_MS = 10_000L;
    private static final Object NOTIFY_LOCK = new Object();
    private static volatile BluetoothDevice notifyingDevice;
    private static volatile CompletableFuture<Integer> pendingNotification;
    private static String originalName;
    private static String advertisedName;
    private static boolean nameChanged;
    private static final int MAX_ATTRIBUTE_LENGTH = 512;
    private static final ConcurrentHashMap<String, Set<BluetoothDevice>> serverSubscribers =
            new ConcurrentHashMap<>();
    private static final Set<BluetoothDevice> serverDevices = ConcurrentHashMap.newKeySet();
    private static final AtomicBoolean advertising = new AtomicBoolean(false);
    private static AdvertiseCallback activeAdvertiseCallback;
    private static CompletableFuture<Integer> pendingServiceAdd;

    private BluetoothBridge() {}

    // Native callbacks implemented in crates/nsh-bluetooth/src/platform/android.rs.
    private static native void onAdapterState(int state);

    private static native void onScanResult(byte[] payload);

    private static native void onConnectionState(String id, boolean connected);

    private static native void onCharacteristicNotification(byte[] payload);

    private static native void onGattRequest(byte[] payload);

    private static native void onScanFailed(int status);

    private static final BroadcastReceiver stateReceiver =
            new BroadcastReceiver() {
                @Override
                public void onReceive(Context context, Intent intent) {
                    if (intent == null
                            || !BluetoothAdapter.ACTION_STATE_CHANGED.equals(intent.getAction())) {
                        return;
                    }
                    int state =
                            intent.getIntExtra(
                                    BluetoothAdapter.EXTRA_STATE, BluetoothAdapter.ERROR);
                    if (state == BluetoothAdapter.STATE_OFF
                            || state == BluetoothAdapter.STATE_TURNING_OFF) {
                        new Thread(BluetoothBridge::releaseAfterAdapterOff).start();
                    } else if (state == BluetoothAdapter.STATE_ON) {
                        new Thread(BluetoothBridge::restoreAfterAdapterOn).start();
                    }
                    safeOnAdapterState(state);
                }
            };

    private static void safeOnAdapterState(int state) {
        try {
            onAdapterState(state);
        } catch (UnsatisfiedLinkError ignored) {
        }
    }

    private static void safeOnScanResult(byte[] payload) {
        try {
            onScanResult(payload);
        } catch (UnsatisfiedLinkError ignored) {
        }
    }

    private static void safeOnConnectionState(String id, boolean connected) {
        try {
            onConnectionState(id, connected);
        } catch (UnsatisfiedLinkError ignored) {
        }
    }

    private static void safeOnNotification(byte[] payload) {
        try {
            onCharacteristicNotification(payload);
        } catch (UnsatisfiedLinkError ignored) {
        }
    }

    private static void safeOnGattRequest(byte[] payload) {
        try {
            onGattRequest(payload);
        } catch (UnsatisfiedLinkError ignored) {
        }
    }

    private static void safeOnScanFailed(int status) {
        try {
            onScanFailed(status);
        } catch (UnsatisfiedLinkError ignored) {
        }
    }

    private static void restoreAfterAdapterOn() {
        synchronized (SERVER_LOCK) {
            if (!advertising.get()) {
                restoreNameLocked();
            }
        }
    }

    private static void releaseAfterAdapterOff() {
        synchronized (SCAN_LOCK) {
            if (activeScanCallback != null) {
                activeScanCallback = null;
                safeOnScanFailed(ERR_POWERED_OFF);
            }
        }
        for (String id : new ArrayList<>(sessions.keySet())) {
            disconnect(id);
        }
        synchronized (SERVER_LOCK) {
            activeAdvertiseCallback = null;
            advertising.set(false);
            if (gattServer != null) {
                try {
                    gattServer.close();
                } catch (SecurityException ignored) {
                }
                gattServer = null;
            }
            serverValues.clear();
            serverDescriptorValues.clear();
            serverSubscribers.clear();
            serverDevices.clear();
            preparedWrites.clear();
        }
    }

    public static int registerCallbacks(Context context) {
        if (context == null) {
            return ERR_UNSUPPORTED;
        }
        synchronized (INIT_LOCK) {
            Context app = context.getApplicationContext();
            if (app == null) {
                app = context;
            }
            appContext = app;
            PackageManager pm = app.getPackageManager();
            if (pm == null || !pm.hasSystemFeature(PackageManager.FEATURE_BLUETOOTH_LE)) {
                return ERR_UNSUPPORTED;
            }
            Object svc = app.getSystemService(Context.BLUETOOTH_SERVICE);
            if (!(svc instanceof BluetoothManager)) {
                return ERR_UNSUPPORTED;
            }
            bluetoothManager = (BluetoothManager) svc;
            bluetoothAdapter = bluetoothManager.getAdapter();
            if (bluetoothAdapter == null) {
                return ERR_UNSUPPORTED;
            }
            if (!receiverRegistered) {
                IntentFilter filter = new IntentFilter(BluetoothAdapter.ACTION_STATE_CHANGED);
                if (Build.VERSION.SDK_INT >= 33) {
                    app.registerReceiver(stateReceiver, filter, Context.RECEIVER_EXPORTED);
                } else {
                    app.registerReceiver(stateReceiver, filter);
                }
                receiverRegistered = true;
            }
            return OK;
        }
    }

    public static int getAdapterState() {
        BluetoothAdapter adapter = bluetoothAdapter;
        if (adapter == null) {
            return -1;
        }
        try {
            return adapter.getState();
        } catch (SecurityException e) {
            return -1;
        }
    }

    private static int checkAdapterReady() {
        BluetoothAdapter adapter = bluetoothAdapter;
        if (adapter == null) {
            return ERR_UNSUPPORTED;
        }
        try {
            if (!adapter.isEnabled()) {
                return ERR_POWERED_OFF;
            }
        } catch (SecurityException e) {
            return ERR_UNAUTHORIZED;
        }
        return OK;
    }

    private static boolean isLocationEnabledForScan() {
        if (Build.VERSION.SDK_INT >= 31) {
            return true;
        }
        Context ctx = appContext;
        if (ctx == null) {
            return true;
        }
        Object svc = ctx.getSystemService(Context.LOCATION_SERVICE);
        if (!(svc instanceof LocationManager)) {
            return true;
        }
        LocationManager lm = (LocationManager) svc;
        if (Build.VERSION.SDK_INT >= 28) {
            return lm.isLocationEnabled();
        }
        return lm.isProviderEnabled(LocationManager.GPS_PROVIDER)
                || lm.isProviderEnabled(LocationManager.NETWORK_PROVIDER);
    }

    public static int startScan(byte[] filterBytes) {
        int ready = checkAdapterReady();
        if (ready != OK) {
            return ready;
        }
        if (!isLocationEnabledForScan()) {
            return ERR_LOCATION_DISABLED;
        }

        List<UUID> serviceUuids;
        Set<String> deviceIds;
        try {
            WireReader reader = new WireReader(filterBytes);
            serviceUuids = reader.readUuidList();
            int deviceCount = reader.readU16();
            deviceIds = ConcurrentHashMap.newKeySet();
            for (int i = 0; i < deviceCount; i++) {
                deviceIds.add(reader.readText().toUpperCase(Locale.ROOT));
            }
        } catch (IllegalArgumentException e) {
            return ERR_INVALID_IDENTIFIERS;
        }

        BluetoothLeScanner scanner;
        try {
            scanner = bluetoothAdapter.getBluetoothLeScanner();
        } catch (SecurityException e) {
            return ERR_UNAUTHORIZED;
        }
        if (scanner == null) {
            return ERR_SCAN_START_FAILED;
        }

        List<ScanFilter> androidFilters = new ArrayList<>();
        for (UUID uuid : serviceUuids) {
            androidFilters.add(new ScanFilter.Builder().setServiceUuid(new ParcelUuid(uuid)).build());
        }
        ScanSettings settings =
                new ScanSettings.Builder()
                        .setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY)
                        .build();

        synchronized (SCAN_LOCK) {
            stopScanLocked();
            scanDeviceFilter = deviceIds;
            ScanCallback callback =
                    new ScanCallback() {
                        @Override
                        public void onScanResult(int callbackType, ScanResult result) {
                            dispatchScanResult(result);
                        }

                        @Override
                        public void onBatchScanResults(List<ScanResult> results) {
                            if (results == null) {
                                return;
                            }
                            for (ScanResult result : results) {
                                dispatchScanResult(result);
                            }
                        }

                        @Override
                        public void onScanFailed(int errorCode) {
                            synchronized (SCAN_LOCK) {
                                if (activeScanCallback != this) {
                                    return;
                                }
                                activeScanCallback = null;
                                safeOnScanFailed(
                                        errorCode == ScanCallback.SCAN_FAILED_FEATURE_UNSUPPORTED
                                                ? ERR_UNSUPPORTED
                                                : ERR_SCAN_START_FAILED);
                            }
                        }
                    };
            try {
                if (androidFilters.isEmpty()) {
                    scanner.startScan(null, settings, callback);
                } else {
                    scanner.startScan(androidFilters, settings, callback);
                }
                activeScanCallback = callback;
                return OK;
            } catch (SecurityException e) {
                return ERR_UNAUTHORIZED;
            } catch (IllegalStateException e) {
                return ERR_POWERED_OFF;
            } catch (RuntimeException e) {
                return ERR_SCAN_START_FAILED;
            }
        }
    }

    public static int stopScan() {
        synchronized (SCAN_LOCK) {
            return stopScanLocked();
        }
    }

    private static int stopScanLocked() {
        ScanCallback callback = activeScanCallback;
        activeScanCallback = null;
        scanDeviceFilter = Collections.emptySet();
        if (callback == null || bluetoothAdapter == null) {
            return OK;
        }
        try {
            BluetoothLeScanner scanner = bluetoothAdapter.getBluetoothLeScanner();
            if (scanner != null) {
                scanner.stopScan(callback);
            }
            return OK;
        } catch (SecurityException e) {
            return ERR_UNAUTHORIZED;
        } catch (IllegalStateException e) {
            return OK;
        }
    }

    private static void dispatchScanResult(ScanResult result) {
        if (result == null) {
            return;
        }
        BluetoothDevice device = result.getDevice();
        if (device == null) {
            return;
        }
        String address = device.getAddress();
        if (address == null) {
            return;
        }
        Set<String> filter = scanDeviceFilter;
        if (!filter.isEmpty() && !filter.contains(address.toUpperCase(Locale.ROOT))) {
            return;
        }

        ScanRecord record = result.getScanRecord();
        String name = record != null ? record.getDeviceName() : null;
        if (name == null) {
            try {
                name = device.getName();
            } catch (SecurityException ignored) {
            }
        }
        int rssi = result.getRssi();
        byte clampedRssi = (byte) Math.max(-128, Math.min(127, rssi));

        List<String> uuids = new ArrayList<>();
        if (record != null && record.getServiceUuids() != null) {
            for (ParcelUuid pu : record.getServiceUuids()) {
                if (pu != null && pu.getUuid() != null) {
                    uuids.add(uuidString(pu.getUuid()));
                }
            }
        }

        byte[] manufacturerData = null;
        if (record != null) {
            SparseArray<byte[]> mfg = record.getManufacturerSpecificData();
            if (mfg != null && mfg.size() > 0) {
                int companyId = mfg.keyAt(0);
                byte[] payload = mfg.valueAt(0);
                int payloadLen = payload != null ? payload.length : 0;
                manufacturerData = new byte[2 + payloadLen];
                manufacturerData[0] = (byte) (companyId & 0xFF);
                manufacturerData[1] = (byte) ((companyId >> 8) & 0xFF);
                if (payloadLen > 0) {
                    System.arraycopy(payload, 0, manufacturerData, 2, payloadLen);
                }
            }
        }

        Byte txPower = null;
        if (record != null) {
            int tx = record.getTxPowerLevel();
            if (tx != Integer.MIN_VALUE) {
                txPower = (byte) Math.max(-128, Math.min(127, tx));
            }
        }

        WireWriter out = new WireWriter();
        out.writeText(address);
        out.writeOptionalText(name);
        out.writeOptionalI8(clampedRssi);
        out.writeU16(uuids.size());
        for (String uuid : uuids) {
            out.writeText(uuid);
        }
        out.writeOptionalBytes(manufacturerData);
        out.writeOptionalI8(txPower);
        safeOnScanResult(out.toByteArray());
    }

    public static byte[] getSystemDevices(byte[] serviceUuidsBytes) {
        int ready = checkAdapterReady();
        if (ready != OK) {
            return errorReply(ready);
        }
        BluetoothManager manager = bluetoothManager;
        if (manager == null) {
            return errorReply(ERR_UNSUPPORTED);
        }
        List<UUID> filterUuids;
        try {
            filterUuids = new WireReader(serviceUuidsBytes).readUuidList();
        } catch (IllegalArgumentException e) {
            return errorReply(ERR_INVALID_IDENTIFIERS);
        }

        List<BluetoothDevice> connected;
        try {
            connected = manager.getConnectedDevices(BluetoothProfile.GATT);
        } catch (SecurityException e) {
            return errorReply(ERR_UNAUTHORIZED);
        }
        List<BluetoothDevice> matched = new ArrayList<>();
        if (connected != null) {
            for (BluetoothDevice device : connected) {
                if (device == null || device.getAddress() == null) {
                    continue;
                }
                if (filterUuids.isEmpty() || sessionMatchesServices(device.getAddress(), filterUuids)) {
                    matched.add(device);
                }
            }
        }

        WireWriter out = new WireWriter();
        out.writeU32(OK);
        out.writeU16(matched.size());
        for (BluetoothDevice device : matched) {
            out.writeText(device.getAddress());
            String name = null;
            try {
                name = device.getName();
            } catch (SecurityException ignored) {
            }
            out.writeOptionalText(name);
        }
        return out.toByteArray();
    }

    private static boolean sessionMatchesServices(String address, List<UUID> wanted) {
        DeviceSession session = sessions.get(address);
        if (session == null || session.gatt == null) {
            return false;
        }
        List<BluetoothGattService> services = session.gatt.getServices();
        if (services == null) {
            return false;
        }
        for (UUID uuid : wanted) {
            for (BluetoothGattService svc : services) {
                if (uuid.equals(svc.getUuid())) {
                    return true;
                }
            }
        }
        return false;
    }

    public static int connect(String id) {
        int ready = checkAdapterReady();
        if (ready != OK) {
            return ready;
        }
        if (id == null || id.isEmpty()) {
            return ERR_INVALID_IDENTIFIERS;
        }
        DeviceSession existing = sessions.get(id);
        if (existing != null && existing.connected) {
            return ERR_ALREADY_CONNECTED;
        }

        BluetoothDevice device;
        try {
            device = bluetoothAdapter.getRemoteDevice(id);
        } catch (IllegalArgumentException e) {
            return ERR_INVALID_IDENTIFIERS;
        } catch (SecurityException e) {
            return ERR_UNAUTHORIZED;
        }
        if (device == null) {
            return ERR_DEVICE_NOT_FOUND;
        }

        DeviceSession session = new DeviceSession(id);
        DeviceSession prev = sessions.put(id, session);
        if (prev != null) {
            prev.close();
        }

        CompletableFuture<OpResult> future = new CompletableFuture<>();
        session.connectFuture = future;
        try {
            BluetoothGatt gatt =
                    device.connectGatt(
                            appContext, false, session.callback, BluetoothDevice.TRANSPORT_LE);
            if (gatt == null) {
                sessions.remove(id, session);
                return ERR_CONNECT_FAILED;
            }
            session.gatt = gatt;
        } catch (SecurityException e) {
            sessions.remove(id, session);
            return ERR_UNAUTHORIZED;
        }
        if (session.cancelled) {
            session.close();
            return ERR_CANCELLED;
        }

        OpResult result = awaitFuture(future, ERR_CONNECT_FAILED);
        if (session.cancelled) {
            session.close();
            return ERR_CANCELLED;
        }
        if (result.status != OK) {
            sessions.remove(id, session);
            session.close();
        }
        return result.status;
    }

    public static int disconnect(String id) {
        if (id == null || id.isEmpty()) {
            return ERR_INVALID_IDENTIFIERS;
        }
        DeviceSession session = sessions.remove(id);
        if (session == null) {
            return OK;
        }
        boolean wasConnected = session.connected;
        session.cancelled = true;
        session.close();
        if (wasConnected) {
            safeOnConnectionState(id, false);
        }
        return OK;
    }

    public static boolean isConnected(String id) {
        if (id == null) {
            return false;
        }
        DeviceSession session = sessions.get(id);
        return session != null && session.connected;
    }

    public static byte[] readRssi(String id) {
        DeviceSession session = requireConnected(id);
        if (session == null) {
            return errorReply(ERR_DEVICE_NOT_CONNECTED);
        }
        OpResult res =
                session.runOp(
                        "rssi",
                        () -> {
                            try {
                                return session.gatt.readRemoteRssi() ? OK : ERR_CONNECT_FAILED;
                            } catch (SecurityException e) {
                                return ERR_UNAUTHORIZED;
                            }
                        });
        if (res.status != OK) {
            return errorReply(res.status);
        }
        WireWriter out = new WireWriter();
        out.writeU32(OK);
        out.writeU8((byte) Math.max(-128, Math.min(127, res.intValue)));
        return out.toByteArray();
    }

    public static byte[] requestMtu(String id, int mtu) {
        DeviceSession session = requireConnected(id);
        if (session == null) {
            return errorReply(ERR_DEVICE_NOT_CONNECTED);
        }
        OpResult res =
                session.runOp(
                        "mtu",
                        () -> {
                            try {
                                return session.gatt.requestMtu(mtu) ? OK : ERR_MTU_CHANGE_FAILED;
                            } catch (SecurityException e) {
                                return ERR_UNAUTHORIZED;
                            }
                        });
        if (res.status != OK) {
            return errorReply(res.status == ERR_TIMEOUT ? ERR_TIMEOUT : ERR_MTU_CHANGE_FAILED);
        }
        WireWriter out = new WireWriter();
        out.writeU32(OK);
        out.writeU16(res.intValue);
        return out.toByteArray();
    }

    public static byte[] discoverServices(String id) {
        DeviceSession session = requireConnected(id);
        if (session == null) {
            return errorReply(ERR_DEVICE_NOT_CONNECTED);
        }
        OpResult res =
                session.runOp(
                        "discover",
                        () -> {
                            try {
                                return session.gatt.discoverServices()
                                        ? OK
                                        : ERR_SERVICES_DISCOVERY_FAILED;
                            } catch (SecurityException e) {
                                return ERR_UNAUTHORIZED;
                            }
                        });
        if (res.status != OK) {
            return errorReply(
                    res.status == ERR_TIMEOUT ? ERR_TIMEOUT : ERR_SERVICES_DISCOVERY_FAILED);
        }
        session.servicesDiscovered = true;
        List<BluetoothGattService> services = session.gatt.getServices();
        if (services == null) {
            services = Collections.emptyList();
        }
        WireWriter out = new WireWriter();
        out.writeU32(OK);
        out.writeU16(services.size());
        for (BluetoothGattService service : services) {
            out.writeText(uuidString(service.getUuid()));
            out.writeU8(service.getType() == BluetoothGattService.SERVICE_TYPE_PRIMARY ? 1 : 0);

            List<BluetoothGattService> included = service.getIncludedServices();
            if (included == null) {
                included = Collections.emptyList();
            }
            out.writeU16(included.size());
            for (BluetoothGattService inc : included) {
                out.writeText(uuidString(inc.getUuid()));
            }

            List<BluetoothGattCharacteristic> chars = service.getCharacteristics();
            if (chars == null) {
                chars = Collections.emptyList();
            }
            out.writeU16(chars.size());
            for (BluetoothGattCharacteristic ch : chars) {
                out.writeText(uuidString(ch.getUuid()));
                out.writeU16(ch.getProperties() & 0xFFFF);
                List<BluetoothGattDescriptor> descs = ch.getDescriptors();
                if (descs == null) {
                    descs = Collections.emptyList();
                }
                out.writeU16(descs.size());
                for (BluetoothGattDescriptor desc : descs) {
                    out.writeText(uuidString(desc.getUuid()));
                    out.writeOptionalBytes(null);
                }
                out.writeU8(0);
            }
        }
        return out.toByteArray();
    }

    public static byte[] readCharacteristic(String id, String serviceUuid, String charUuid) {
        DeviceSession session = requireConnected(id);
        if (session == null) {
            return errorReply(ERR_DEVICE_NOT_CONNECTED);
        }
        LookupResult<BluetoothGattCharacteristic> lookup =
                findCharacteristic(session, serviceUuid, charUuid);
        if (lookup.error != OK) {
            return errorReply(lookup.error);
        }
        BluetoothGattCharacteristic ch = lookup.value;
        OpResult res =
                session.runOp(
                        opTag("read", ch),
                        () -> {
                            try {
                                return session.gatt.readCharacteristic(ch)
                                        ? OK
                                        : ERR_CHAR_READ_FAILED;
                            } catch (SecurityException e) {
                                return ERR_UNAUTHORIZED;
                            }
                        });
        if (res.status != OK) {
            return errorReply(res.status == ERR_TIMEOUT ? ERR_TIMEOUT : ERR_CHAR_READ_FAILED);
        }
        byte[] value = res.bytes != null ? res.bytes : new byte[0];
        WireWriter out = new WireWriter();
        out.writeU32(OK);
        out.writeRaw(value);
        return out.toByteArray();
    }

    @SuppressWarnings("deprecation")
    public static int writeCharacteristic(
            String id, String serviceUuid, String charUuid, byte[] data, boolean withResponse) {
        DeviceSession session = requireConnected(id);
        if (session == null) {
            return ERR_DEVICE_NOT_CONNECTED;
        }
        LookupResult<BluetoothGattCharacteristic> lookup =
                findCharacteristic(session, serviceUuid, charUuid);
        if (lookup.error != OK) {
            return lookup.error;
        }
        BluetoothGattCharacteristic ch = lookup.value;
        byte[] payload = data != null ? data : new byte[0];
        int writeType =
                withResponse
                        ? BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT
                        : BluetoothGattCharacteristic.WRITE_TYPE_NO_RESPONSE;
        OpResult res =
                session.runOp(
                        opTag("write", ch),
                        () -> {
                            try {
                                if (Build.VERSION.SDK_INT >= 33) {
                                    int code =
                                            session.gatt.writeCharacteristic(
                                                    ch, payload, writeType);
                                    return code == BluetoothStatusCodes.SUCCESS
                                            ? OK
                                            : ERR_CHAR_WRITE_FAILED;
                                } else {
                                    ch.setWriteType(writeType);
                                    ch.setValue(payload);
                                    return session.gatt.writeCharacteristic(ch)
                                            ? OK
                                            : ERR_CHAR_WRITE_FAILED;
                                }
                            } catch (SecurityException e) {
                                return ERR_UNAUTHORIZED;
                            }
                        });
        return res.status == OK
                ? OK
                : (res.status == ERR_TIMEOUT ? ERR_TIMEOUT : ERR_CHAR_WRITE_FAILED);
    }

    @SuppressWarnings("deprecation")
    public static int setCharacteristicNotification(
            String id, String serviceUuid, String charUuid, boolean enable) {
        DeviceSession session = requireConnected(id);
        if (session == null) {
            return ERR_DEVICE_NOT_CONNECTED;
        }
        LookupResult<BluetoothGattCharacteristic> lookup =
                findCharacteristic(session, serviceUuid, charUuid);
        if (lookup.error != OK) {
            return lookup.error;
        }
        BluetoothGattCharacteristic ch = lookup.value;
        try {
            if (!session.gatt.setCharacteristicNotification(ch, enable)) {
                return ERR_CHAR_NOTIFY_FAILED;
            }
        } catch (SecurityException e) {
            return ERR_UNAUTHORIZED;
        }

        BluetoothGattDescriptor cccd = ch.getDescriptor(CCCD_UUID);
        if (cccd == null) {
            return OK;
        }
        final byte[] cccdValue;
        if (!enable) {
            cccdValue = BluetoothGattDescriptor.DISABLE_NOTIFICATION_VALUE;
        } else if ((ch.getProperties() & BluetoothGattCharacteristic.PROPERTY_NOTIFY) != 0) {
            cccdValue = BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE;
        } else {
            cccdValue = BluetoothGattDescriptor.ENABLE_INDICATION_VALUE;
        }

        OpResult res =
                session.runOp(
                        opTag("writeDescriptor", cccd),
                        () -> {
                            try {
                                if (Build.VERSION.SDK_INT >= 33) {
                                    int code = session.gatt.writeDescriptor(cccd, cccdValue);
                                    return code == BluetoothStatusCodes.SUCCESS
                                            ? OK
                                            : ERR_CHAR_NOTIFY_FAILED;
                                } else {
                                    cccd.setValue(cccdValue);
                                    return session.gatt.writeDescriptor(cccd)
                                            ? OK
                                            : ERR_CHAR_NOTIFY_FAILED;
                                }
                            } catch (SecurityException e) {
                                return ERR_UNAUTHORIZED;
                            }
                        });
        return res.status == OK
                ? OK
                : (res.status == ERR_TIMEOUT ? ERR_TIMEOUT : ERR_CHAR_NOTIFY_FAILED);
    }

    public static byte[] readDescriptor(
            String id, String serviceUuid, String charUuid, String descUuid) {
        DeviceSession session = requireConnected(id);
        if (session == null) {
            return errorReply(ERR_DEVICE_NOT_CONNECTED);
        }
        LookupResult<BluetoothGattDescriptor> lookup =
                findDescriptor(session, serviceUuid, charUuid, descUuid);
        if (lookup.error != OK) {
            return errorReply(lookup.error);
        }
        BluetoothGattDescriptor desc = lookup.value;
        OpResult res =
                session.runOp(
                        opTag("readDescriptor", desc),
                        () -> {
                            try {
                                return session.gatt.readDescriptor(desc)
                                        ? OK
                                        : ERR_DESC_READ_FAILED;
                            } catch (SecurityException e) {
                                return ERR_UNAUTHORIZED;
                            }
                        });
        if (res.status != OK) {
            return errorReply(res.status == ERR_TIMEOUT ? ERR_TIMEOUT : ERR_DESC_READ_FAILED);
        }
        byte[] value = res.bytes != null ? res.bytes : new byte[0];
        WireWriter out = new WireWriter();
        out.writeU32(OK);
        out.writeRaw(value);
        return out.toByteArray();
    }

    @SuppressWarnings("deprecation")
    public static int writeDescriptor(
            String id, String serviceUuid, String charUuid, String descUuid, byte[] data) {
        DeviceSession session = requireConnected(id);
        if (session == null) {
            return ERR_DEVICE_NOT_CONNECTED;
        }
        LookupResult<BluetoothGattDescriptor> lookup =
                findDescriptor(session, serviceUuid, charUuid, descUuid);
        if (lookup.error != OK) {
            return lookup.error;
        }
        BluetoothGattDescriptor desc = lookup.value;
        byte[] payload = data != null ? data : new byte[0];
        OpResult res =
                session.runOp(
                        opTag("writeDescriptor", desc),
                        () -> {
                            try {
                                if (Build.VERSION.SDK_INT >= 33) {
                                    int code = session.gatt.writeDescriptor(desc, payload);
                                    return code == BluetoothStatusCodes.SUCCESS
                                            ? OK
                                            : ERR_DESC_WRITE_FAILED;
                                } else {
                                    desc.setValue(payload);
                                    return session.gatt.writeDescriptor(desc)
                                            ? OK
                                            : ERR_DESC_WRITE_FAILED;
                                }
                            } catch (SecurityException e) {
                                return ERR_UNAUTHORIZED;
                            }
                        });
        return res.status == OK
                ? OK
                : (res.status == ERR_TIMEOUT ? ERR_TIMEOUT : ERR_DESC_WRITE_FAILED);
    }

    // --- Peripheral / GATT Server ---

    private static BluetoothGattServer ensureServerLocked() throws SecurityException {
        if (gattServer != null) {
            return gattServer;
        }
        if (bluetoothManager == null || appContext == null) {
            return null;
        }
        gattServer = bluetoothManager.openGattServer(appContext, serverCallback);
        return gattServer;
    }

    public static int addService(byte[] payload) {
        int ready = checkAdapterReady();
        if (ready != OK) {
            return ready;
        }
        DecodedService decoded;
        try {
            decoded = decodeServicePayload(payload);
        } catch (IllegalArgumentException e) {
            return ERR_INVALID_IDENTIFIERS;
        }
        BluetoothGattService service = decoded.service;

        synchronized (SERVER_LOCK) {
            BluetoothGattServer server;
            try {
                server = ensureServerLocked();
            } catch (SecurityException e) {
                return ERR_UNAUTHORIZED;
            }
            if (server == null || server.getService(service.getUuid()) != null) {
                return ERR_SERVER_FAILED;
            }
            for (UUID uuid : decoded.included) {
                BluetoothGattService included = server.getService(uuid);
                if (included == null) {
                    return ERR_SERVICE_NOT_FOUND;
                }
                if (!service.addService(included)) {
                    return ERR_SERVER_FAILED;
                }
            }
            CompletableFuture<Integer> future = new CompletableFuture<>();
            pendingServiceAdd = future;
            try {
                if (!server.addService(service)) {
                    pendingServiceAdd = null;
                    return ERR_SERVER_FAILED;
                }
            } catch (SecurityException e) {
                pendingServiceAdd = null;
                return ERR_UNAUTHORIZED;
            }
            try {
                Integer status = future.get(OP_TIMEOUT_MS, TimeUnit.MILLISECONDS);
                if (status == null || status != BluetoothGatt.GATT_SUCCESS) {
                    return ERR_SERVER_FAILED;
                }
                serverValues.putAll(decoded.values);
                serverDescriptorValues.putAll(decoded.descriptorValues);
                return OK;
            } catch (TimeoutException e) {
                return ERR_TIMEOUT;
            } catch (Exception e) {
                return ERR_SERVER_FAILED;
            } finally {
                pendingServiceAdd = null;
            }
        }
    }

    public static int removeService(String serviceUuid) {
        UUID uuid;
        try {
            uuid = UUID.fromString(serviceUuid);
        } catch (IllegalArgumentException e) {
            return ERR_INVALID_IDENTIFIERS;
        }
        synchronized (SERVER_LOCK) {
            if (gattServer == null) {
                return OK;
            }
            try {
                BluetoothGattService svc = gattServer.getService(uuid);
                if (svc != null) {
                    gattServer.removeService(svc);
                }
                String prefix = uuidString(uuid) + "|";
                serverValues.keySet().removeIf(k -> k.startsWith(prefix));
                serverDescriptorValues.keySet().removeIf(k -> k.startsWith(prefix));
                serverSubscribers.keySet().removeIf(k -> k.startsWith(prefix));
                return OK;
            } catch (SecurityException e) {
                return ERR_UNAUTHORIZED;
            }
        }
    }

    public static int startAdvertising(String localName, byte[] serviceUuidsBytes) {
        int ready = checkAdapterReady();
        if (ready != OK) {
            return ready;
        }
        List<UUID> uuids;
        try {
            uuids = new WireReader(serviceUuidsBytes).readUuidList();
        } catch (IllegalArgumentException e) {
            return ERR_INVALID_IDENTIFIERS;
        }

        BluetoothLeAdvertiser advertiser;
        try {
            advertiser = bluetoothAdapter.getBluetoothLeAdvertiser();
        } catch (SecurityException e) {
            return ERR_UNAUTHORIZED;
        }
        if (advertiser == null) {
            return ERR_UNSUPPORTED;
        }

        synchronized (SERVER_LOCK) {
            stopAdvertisingLocked();
            boolean named = localName != null && !localName.isEmpty();
            if (named) {
                try {
                    String current = bluetoothAdapter.getName();
                    if (originalName == null || !advertisedName.equals(current)) {
                        originalName = current;
                    }
                    advertisedName = localName;
                    nameChanged = bluetoothAdapter.setName(localName) || nameChanged;
                } catch (SecurityException ignored) {
                }
            }
            AdvertiseSettings settings =
                    new AdvertiseSettings.Builder()
                            .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_LATENCY)
                            .setConnectable(true)
                            .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_HIGH)
                            .build();
            AdvertiseData.Builder dataBuilder =
                    new AdvertiseData.Builder().setIncludeDeviceName(false);
            for (UUID uuid : uuids) {
                dataBuilder.addServiceUuid(new ParcelUuid(uuid));
            }
            AdvertiseData response =
                    new AdvertiseData.Builder().setIncludeDeviceName(named).build();
            CompletableFuture<Integer> startFuture = new CompletableFuture<>();
            AdvertiseCallback callback =
                    new AdvertiseCallback() {
                        @Override
                        public void onStartSuccess(AdvertiseSettings settingsInEffect) {
                            advertising.set(true);
                            startFuture.complete(OK);
                        }

                        @Override
                        public void onStartFailure(int errorCode) {
                            advertising.set(false);
                            startFuture.complete(ERR_ADVERTISE_FAILED);
                        }
                    };
            try {
                advertiser.startAdvertising(settings, dataBuilder.build(), response, callback);
            } catch (SecurityException e) {
                restoreNameLocked();
                return ERR_UNAUTHORIZED;
            } catch (RuntimeException e) {
                restoreNameLocked();
                return ERR_ADVERTISE_FAILED;
            }
            try {
                Integer result = startFuture.get(OP_TIMEOUT_MS, TimeUnit.MILLISECONDS);
                if (result != null && result == OK) {
                    activeAdvertiseCallback = callback;
                    return OK;
                }
                restoreNameLocked();
                return ERR_ADVERTISE_FAILED;
            } catch (TimeoutException e) {
                restoreNameLocked();
                return ERR_TIMEOUT;
            } catch (Exception e) {
                restoreNameLocked();
                return ERR_ADVERTISE_FAILED;
            }
        }
    }

    private static void restoreNameLocked() {
        if (!nameChanged || originalName == null || bluetoothAdapter == null) {
            return;
        }
        try {
            nameChanged = !bluetoothAdapter.setName(originalName);
        } catch (SecurityException ignored) {
        }
    }

    public static int stopAdvertising() {
        synchronized (SERVER_LOCK) {
            return stopAdvertisingLocked();
        }
    }

    private static int stopAdvertisingLocked() {
        AdvertiseCallback callback = activeAdvertiseCallback;
        activeAdvertiseCallback = null;
        advertising.set(false);
        restoreNameLocked();
        if (callback == null || bluetoothAdapter == null) {
            return OK;
        }
        try {
            BluetoothLeAdvertiser advertiser = bluetoothAdapter.getBluetoothLeAdvertiser();
            if (advertiser != null) {
                advertiser.stopAdvertising(callback);
            }
            return OK;
        } catch (SecurityException e) {
            return ERR_UNAUTHORIZED;
        } catch (IllegalStateException e) {
            return OK;
        }
    }

    public static boolean isAdvertising() {
        return advertising.get();
    }

    public static int setCharacteristicValue(String serviceUuid, String charUuid, byte[] value) {
        UUID sUuid;
        UUID cUuid;
        try {
            sUuid = UUID.fromString(serviceUuid);
            cUuid = UUID.fromString(charUuid);
        } catch (IllegalArgumentException e) {
            return ERR_INVALID_IDENTIFIERS;
        }
        byte[] copy = value != null ? Arrays.copyOf(value, value.length) : new byte[0];
        serverValues.put(serverKey(sUuid, cUuid), copy);
        return OK;
    }

    public static int notify(String serviceUuid, String charUuid, byte[] data) {
        UUID sUuid;
        UUID cUuid;
        try {
            sUuid = UUID.fromString(serviceUuid);
            cUuid = UUID.fromString(charUuid);
        } catch (IllegalArgumentException e) {
            return ERR_INVALID_IDENTIFIERS;
        }
        byte[] payload = data != null ? Arrays.copyOf(data, data.length) : new byte[0];
        String key = serverKey(sUuid, cUuid);

        synchronized (NOTIFY_LOCK) {
            BluetoothGattServer server;
            BluetoothGattCharacteristic ch;
            synchronized (SERVER_LOCK) {
                server = gattServer;
                if (server == null) {
                    return ERR_SERVER_FAILED;
                }
                BluetoothGattService svc = server.getService(sUuid);
                if (svc == null) {
                    return ERR_SERVICE_NOT_FOUND;
                }
                ch = svc.getCharacteristic(cUuid);
                if (ch == null) {
                    return ERR_CHAR_NOT_FOUND;
                }
                serverValues.put(key, payload);
            }
            boolean confirm =
                    (ch.getProperties() & BluetoothGattCharacteristic.PROPERTY_NOTIFY) == 0
                            && (ch.getProperties() & BluetoothGattCharacteristic.PROPERTY_INDICATE)
                                    != 0;
            Set<BluetoothDevice> subscribers = serverSubscribers.get(key);
            if (subscribers == null || subscribers.isEmpty()) {
                return ERR_CHAR_NOTIFY_FAILED;
            }
            for (BluetoothDevice device : new ArrayList<>(subscribers)) {
                int status = notifyOne(server, device, ch, confirm, payload);
                if (status != OK) {
                    return status;
                }
            }
            return OK;
        }
    }

    @SuppressWarnings("deprecation")
    private static int notifyOne(
            BluetoothGattServer server,
            BluetoothDevice device,
            BluetoothGattCharacteristic ch,
            boolean confirm,
            byte[] payload) {
        CompletableFuture<Integer> sent = new CompletableFuture<>();
        notifyingDevice = device;
        pendingNotification = sent;
        try {
            boolean accepted;
            if (Build.VERSION.SDK_INT >= 33) {
                accepted =
                        server.notifyCharacteristicChanged(device, ch, confirm, payload)
                                == BluetoothStatusCodes.SUCCESS;
            } else {
                ch.setValue(payload);
                accepted = server.notifyCharacteristicChanged(device, ch, confirm);
            }
            if (!accepted) {
                return ERR_CHAR_NOTIFY_FAILED;
            }
            Integer status = sent.get(NOTIFY_TIMEOUT_MS, TimeUnit.MILLISECONDS);
            return status != null && status == BluetoothGatt.GATT_SUCCESS
                    ? OK
                    : ERR_CHAR_NOTIFY_FAILED;
        } catch (SecurityException e) {
            return ERR_UNAUTHORIZED;
        } catch (TimeoutException e) {
            return ERR_TIMEOUT;
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return ERR_CANCELLED;
        } catch (Exception e) {
            return ERR_CHAR_NOTIFY_FAILED;
        } finally {
            pendingNotification = null;
            notifyingDevice = null;
        }
    }

    private static void completeNotification(BluetoothDevice device, int status) {
        CompletableFuture<Integer> pending = pendingNotification;
        if (pending != null && device.equals(notifyingDevice)) {
            pending.complete(status);
        }
    }

    private static final BluetoothGattServerCallback serverCallback =
            new BluetoothGattServerCallback() {
                @Override
                public void onServiceAdded(int status, BluetoothGattService service) {
                    CompletableFuture<Integer> f = pendingServiceAdd;
                    if (f != null) {
                        f.complete(status);
                    }
                }

                @Override
                public void onConnectionStateChange(
                        BluetoothDevice device, int status, int newState) {
                    if (device == null) {
                        return;
                    }
                    if (newState == BluetoothProfile.STATE_CONNECTED) {
                        serverDevices.add(device);
                    } else if (newState == BluetoothProfile.STATE_DISCONNECTED) {
                        serverDevices.remove(device);
                        for (Set<BluetoothDevice> subs : serverSubscribers.values()) {
                            subs.remove(device);
                        }
                        preparedWrites.keySet().removeIf(k -> k.startsWith(device.getAddress() + " "));
                        completeNotification(device, BluetoothGatt.GATT_FAILURE);
                    }
                }

                @Override
                public void onCharacteristicReadRequest(
                        BluetoothDevice device,
                        int requestId,
                        int offset,
                        BluetoothGattCharacteristic characteristic) {
                    BluetoothGattService svc = characteristic.getService();
                    if (svc != null) {
                        emitReadRequest(svc.getUuid(), characteristic.getUuid(), offset);
                    }
                    byte[] full =
                            svc != null
                                    ? serverValues.get(
                                            serverKey(svc.getUuid(), characteristic.getUuid()))
                                    : null;
                    if (full == null) {
                        full = new byte[0];
                    }
                    byte[] slice =
                            offset >= full.length
                                    ? new byte[0]
                                    : Arrays.copyOfRange(full, offset, full.length);
                    try {
                        if (gattServer != null) {
                            gattServer.sendResponse(
                                    device, requestId, BluetoothGatt.GATT_SUCCESS, offset, slice);
                        }
                    } catch (SecurityException ignored) {
                    }
                }

                @Override
                public void onCharacteristicWriteRequest(
                        BluetoothDevice device,
                        int requestId,
                        BluetoothGattCharacteristic characteristic,
                        boolean preparedWrite,
                        boolean responseNeeded,
                        int offset,
                        byte[] value) {
                    byte[] bytes = value != null ? value : new byte[0];
                    BluetoothGattService svc = characteristic.getService();
                    int status = BluetoothGatt.GATT_SUCCESS;
                    if (svc != null) {
                        String key = serverKey(svc.getUuid(), characteristic.getUuid());
                        if (offset + bytes.length > MAX_ATTRIBUTE_LENGTH) {
                            status = BluetoothGatt.GATT_INVALID_ATTRIBUTE_LENGTH;
                        } else if (preparedWrite) {
                            PreparedWrite pending =
                                    preparedWrites.computeIfAbsent(
                                            device.getAddress() + " " + key,
                                            k ->
                                                    new PreparedWrite(
                                                            svc.getUuid(),
                                                            characteristic.getUuid(),
                                                            offset));
                            if (offset != pending.offset + pending.data.size()) {
                                status = BluetoothGatt.GATT_INVALID_OFFSET;
                            } else {
                                pending.data.write(bytes, 0, bytes.length);
                            }
                        } else {
                            byte[] written = writeAt(serverValues.get(key), offset, bytes);
                            if (written == null) {
                                status = BluetoothGatt.GATT_INVALID_OFFSET;
                            } else {
                                serverValues.put(key, written);
                                emitWriteRequest(
                                        svc.getUuid(),
                                        characteristic.getUuid(),
                                        offset,
                                        bytes,
                                        responseNeeded);
                            }
                        }
                    }
                    if (responseNeeded) {
                        try {
                            if (gattServer != null) {
                                gattServer.sendResponse(device, requestId, status, offset, bytes);
                            }
                        } catch (SecurityException ignored) {
                        }
                    }
                }

                @Override
                public void onExecuteWrite(BluetoothDevice device, int requestId, boolean execute) {
                    String prefix = device.getAddress() + " ";
                    int status = BluetoothGatt.GATT_SUCCESS;
                    for (String id : new ArrayList<>(preparedWrites.keySet())) {
                        if (!id.startsWith(prefix)) {
                            continue;
                        }
                        PreparedWrite pending = preparedWrites.remove(id);
                        if (!execute || pending == null) {
                            continue;
                        }
                        String key = serverKey(pending.serviceUuid, pending.charUuid);
                        byte[] data = pending.data.toByteArray();
                        byte[] written = writeAt(serverValues.get(key), pending.offset, data);
                        if (written == null) {
                            status = BluetoothGatt.GATT_INVALID_OFFSET;
                            continue;
                        }
                        serverValues.put(key, written);
                        emitWriteRequest(
                                pending.serviceUuid,
                                pending.charUuid,
                                pending.offset,
                                data,
                                true);
                    }
                    try {
                        if (gattServer != null) {
                            gattServer.sendResponse(device, requestId, status, 0, null);
                        }
                    } catch (SecurityException ignored) {
                    }
                }

                @Override
                public void onNotificationSent(BluetoothDevice device, int status) {
                    completeNotification(device, status);
                }

                @Override
                public void onDescriptorReadRequest(
                        BluetoothDevice device,
                        int requestId,
                        int offset,
                        BluetoothGattDescriptor descriptor) {
                    BluetoothGattCharacteristic ch = descriptor.getCharacteristic();
                    BluetoothGattService svc = ch != null ? ch.getService() : null;
                    byte[] full = new byte[0];
                    if (svc != null) {
                        String key = serverKey(svc.getUuid(), ch.getUuid());
                        if (CCCD_UUID.equals(descriptor.getUuid())) {
                            Set<BluetoothDevice> subs = serverSubscribers.get(key);
                            boolean subscribed = subs != null && subs.contains(device);
                            boolean notifies =
                                    (ch.getProperties()
                                                    & BluetoothGattCharacteristic.PROPERTY_NOTIFY)
                                            != 0;
                            full =
                                    !subscribed
                                            ? BluetoothGattDescriptor.DISABLE_NOTIFICATION_VALUE
                                            : notifies
                                                    ? BluetoothGattDescriptor
                                                            .ENABLE_NOTIFICATION_VALUE
                                                    : BluetoothGattDescriptor
                                                            .ENABLE_INDICATION_VALUE;
                        } else {
                            byte[] stored =
                                    serverDescriptorValues.get(
                                            key + "|" + uuidString(descriptor.getUuid()));
                            if (stored != null) {
                                full = stored;
                            }
                        }
                    }
                    int status =
                            offset > full.length
                                    ? BluetoothGatt.GATT_INVALID_OFFSET
                                    : BluetoothGatt.GATT_SUCCESS;
                    byte[] slice =
                            offset >= full.length
                                    ? new byte[0]
                                    : Arrays.copyOfRange(full, offset, full.length);
                    try {
                        if (gattServer != null) {
                            gattServer.sendResponse(device, requestId, status, offset, slice);
                        }
                    } catch (SecurityException ignored) {
                    }
                }

                @Override
                public void onDescriptorWriteRequest(
                        BluetoothDevice device,
                        int requestId,
                        BluetoothGattDescriptor descriptor,
                        boolean preparedWrite,
                        boolean responseNeeded,
                        int offset,
                        byte[] value) {
                    if (CCCD_UUID.equals(descriptor.getUuid()) && value != null) {
                        BluetoothGattCharacteristic ch = descriptor.getCharacteristic();
                        BluetoothGattService svc = ch != null ? ch.getService() : null;
                        if (svc != null) {
                            String key = serverKey(svc.getUuid(), ch.getUuid());
                            boolean enable =
                                    Arrays.equals(
                                                    value,
                                                    BluetoothGattDescriptor
                                                            .ENABLE_NOTIFICATION_VALUE)
                                            || Arrays.equals(
                                                    value,
                                                    BluetoothGattDescriptor
                                                            .ENABLE_INDICATION_VALUE);
                            Set<BluetoothDevice> subs =
                                    serverSubscribers.computeIfAbsent(
                                            key, k -> ConcurrentHashMap.newKeySet());
                            if (enable) {
                                subs.add(device);
                            } else {
                                subs.remove(device);
                            }
                        }
                    }
                    if (responseNeeded) {
                        try {
                            if (gattServer != null) {
                                gattServer.sendResponse(
                                        device,
                                        requestId,
                                        BluetoothGatt.GATT_SUCCESS,
                                        offset,
                                        value);
                            }
                        } catch (SecurityException ignored) {
                        }
                    }
                }
            };

    private static void emitReadRequest(UUID serviceUuid, UUID charUuid, int offset) {
        WireWriter out = new WireWriter();
        out.writeText(uuidString(serviceUuid));
        out.writeText(uuidString(charUuid));
        out.writeU8(0);
        out.writeU32(offset);
        safeOnGattRequest(out.toByteArray());
    }

    private static void emitWriteRequest(
            UUID serviceUuid, UUID charUuid, int offset, byte[] data, boolean withResponse) {
        WireWriter out = new WireWriter();
        out.writeText(uuidString(serviceUuid));
        out.writeText(uuidString(charUuid));
        out.writeU8(1);
        out.writeU32(offset);
        out.writeBytes(data);
        out.writeU8(withResponse ? 1 : 0);
        safeOnGattRequest(out.toByteArray());
    }

    private static byte[] writeAt(byte[] current, int offset, byte[] data) {
        byte[] base = current != null ? current : new byte[0];
        if (offset < 0 || offset > base.length) {
            return null;
        }
        byte[] written = Arrays.copyOf(base, offset + data.length);
        System.arraycopy(data, 0, written, offset, data.length);
        return written;
    }

    private static DecodedService decodeServicePayload(byte[] payload) {
        WireReader r = new WireReader(payload);
        int count = r.readU16();
        if (count < 1) {
            throw new IllegalArgumentException("empty service payload");
        }
        UUID serviceUuid = r.readUuid();
        boolean primary = r.readU8() != 0;
        DecodedService decoded =
                new DecodedService(
                        new BluetoothGattService(
                                serviceUuid,
                                primary
                                        ? BluetoothGattService.SERVICE_TYPE_PRIMARY
                                        : BluetoothGattService.SERVICE_TYPE_SECONDARY));
        int includedCount = r.readU16();
        for (int i = 0; i < includedCount; i++) {
            decoded.included.add(r.readUuid());
        }
        int charCount = r.readU16();
        for (int i = 0; i < charCount; i++) {
            UUID charUuid = r.readUuid();
            int props = r.readU16();
            int perms = permissionsForProperties(props);
            BluetoothGattCharacteristic ch = new BluetoothGattCharacteristic(charUuid, props, perms);
            int descCount = r.readU16();
            boolean hasCccd = false;
            for (int j = 0; j < descCount; j++) {
                UUID descUuid = r.readUuid();
                boolean cccd = CCCD_UUID.equals(descUuid);
                hasCccd = hasCccd || cccd;
                if (r.readU8() != 0) {
                    decoded.descriptorValues.put(
                            serverKey(serviceUuid, charUuid) + "|" + uuidString(descUuid),
                            r.readBytes());
                }
                ch.addDescriptor(
                        new BluetoothGattDescriptor(
                                descUuid,
                                cccd
                                        ? BluetoothGattDescriptor.PERMISSION_READ
                                                | BluetoothGattDescriptor.PERMISSION_WRITE
                                        : BluetoothGattDescriptor.PERMISSION_READ));
            }
            if (!hasCccd
                    && ((props
                                    & (BluetoothGattCharacteristic.PROPERTY_NOTIFY
                                            | BluetoothGattCharacteristic.PROPERTY_INDICATE))
                            != 0)) {
                ch.addDescriptor(
                        new BluetoothGattDescriptor(
                                CCCD_UUID,
                                BluetoothGattDescriptor.PERMISSION_READ
                                        | BluetoothGattDescriptor.PERMISSION_WRITE));
            }
            if (r.readU8() != 0) {
                decoded.values.put(serverKey(serviceUuid, charUuid), r.readBytes());
            }
            decoded.service.addCharacteristic(ch);
        }
        return decoded;
    }

    private static int permissionsForProperties(int props) {
        int perms = 0;
        if ((props & BluetoothGattCharacteristic.PROPERTY_READ) != 0) {
            perms |= BluetoothGattCharacteristic.PERMISSION_READ;
        }
        if ((props
                        & (BluetoothGattCharacteristic.PROPERTY_WRITE
                                | BluetoothGattCharacteristic.PROPERTY_WRITE_NO_RESPONSE
                                | BluetoothGattCharacteristic.PROPERTY_SIGNED_WRITE))
                != 0) {
            perms |= BluetoothGattCharacteristic.PERMISSION_WRITE;
        }
        return perms;
    }

    // --- Helpers ---

    private static DeviceSession requireConnected(String id) {
        if (id == null) {
            return null;
        }
        DeviceSession session = sessions.get(id);
        if (session == null || !session.connected || session.gatt == null) {
            return null;
        }
        return session;
    }

    private static LookupResult<BluetoothGattCharacteristic> findCharacteristic(
            DeviceSession session, String serviceUuidStr, String charUuidStr) {
        UUID sUuid;
        UUID cUuid;
        try {
            sUuid = UUID.fromString(serviceUuidStr);
            cUuid = UUID.fromString(charUuidStr);
        } catch (IllegalArgumentException e) {
            return LookupResult.error(ERR_INVALID_IDENTIFIERS);
        }
        if (!session.servicesDiscovered) {
            return LookupResult.error(ERR_SERVICES_NOT_DISCOVERED);
        }
        BluetoothGattService svc = session.gatt.getService(sUuid);
        if (svc == null) {
            return LookupResult.error(ERR_SERVICE_NOT_FOUND);
        }
        BluetoothGattCharacteristic ch = svc.getCharacteristic(cUuid);
        if (ch == null) {
            return LookupResult.error(ERR_CHAR_NOT_FOUND);
        }
        return LookupResult.ok(ch);
    }

    private static LookupResult<BluetoothGattDescriptor> findDescriptor(
            DeviceSession session, String serviceUuidStr, String charUuidStr, String descUuidStr) {
        LookupResult<BluetoothGattCharacteristic> chRes =
                findCharacteristic(session, serviceUuidStr, charUuidStr);
        if (chRes.error != OK) {
            return LookupResult.error(chRes.error);
        }
        UUID dUuid;
        try {
            dUuid = UUID.fromString(descUuidStr);
        } catch (IllegalArgumentException e) {
            return LookupResult.error(ERR_INVALID_IDENTIFIERS);
        }
        BluetoothGattDescriptor desc = chRes.value.getDescriptor(dUuid);
        if (desc == null) {
            return LookupResult.error(ERR_DESC_NOT_FOUND);
        }
        return LookupResult.ok(desc);
    }

    private static String uuidString(UUID uuid) {
        return uuid.toString().toLowerCase(Locale.ROOT);
    }

    private static String serverKey(UUID serviceUuid, UUID charUuid) {
        return uuidString(serviceUuid) + "|" + uuidString(charUuid);
    }

    private static byte[] errorReply(int status) {
        WireWriter out = new WireWriter();
        out.writeU32(status);
        return out.toByteArray();
    }

    private static OpResult awaitFuture(CompletableFuture<OpResult> future, int fallbackError) {
        try {
            OpResult res = future.get(OP_TIMEOUT_MS, TimeUnit.MILLISECONDS);
            return res != null ? res : OpResult.err(fallbackError);
        } catch (TimeoutException e) {
            return OpResult.err(ERR_TIMEOUT);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return OpResult.err(ERR_CANCELLED);
        } catch (Exception e) {
            return OpResult.err(fallbackError);
        }
    }

    private static final class LookupResult<T> {
        final T value;
        final int error;

        private LookupResult(T value, int error) {
            this.value = value;
            this.error = error;
        }

        static <T> LookupResult<T> ok(T value) {
            return new LookupResult<>(value, OK);
        }

        static <T> LookupResult<T> error(int error) {
            return new LookupResult<>(null, error);
        }
    }

    private static final class OpResult {
        final int status;
        final int intValue;
        final byte[] bytes;

        private OpResult(int status, int intValue, byte[] bytes) {
            this.status = status;
            this.intValue = intValue;
            this.bytes = bytes;
        }

        static OpResult ok() {
            return new OpResult(OK, 0, null);
        }

        static OpResult okInt(int value) {
            return new OpResult(OK, value, null);
        }

        static OpResult okBytes(byte[] bytes) {
            return new OpResult(OK, 0, bytes);
        }

        static OpResult err(int status) {
            return new OpResult(status == OK ? -1 : status, 0, null);
        }
    }

    @FunctionalInterface
    private interface IntAction {
        int run();
    }

    private static final class PreparedWrite {
        final UUID serviceUuid;
        final UUID charUuid;
        final int offset;
        final ByteArrayOutputStream data = new ByteArrayOutputStream();

        PreparedWrite(UUID serviceUuid, UUID charUuid, int offset) {
            this.serviceUuid = serviceUuid;
            this.charUuid = charUuid;
            this.offset = offset;
        }
    }

    private static final class DecodedService {
        final BluetoothGattService service;
        final List<UUID> included = new ArrayList<>();
        final Map<String, byte[]> values = new HashMap<>();
        final Map<String, byte[]> descriptorValues = new HashMap<>();

        DecodedService(BluetoothGattService service) {
            this.service = service;
        }
    }

    private static final class PendingOp {
        final String tag;
        final CompletableFuture<OpResult> future = new CompletableFuture<>();

        PendingOp(String tag) {
            this.tag = tag;
        }
    }

    private static String opTag(String kind, BluetoothGattCharacteristic ch) {
        return kind + " " + ch.getUuid() + " " + ch.getInstanceId();
    }

    private static String opTag(String kind, BluetoothGattDescriptor desc) {
        return opTag(kind, desc.getCharacteristic()) + " " + desc.getUuid();
    }

    private static final class DeviceSession {
        final String id;
        final ReentrantLock opLock = new ReentrantLock();
        volatile BluetoothGatt gatt;
        volatile boolean connected;
        volatile boolean cancelled;
        volatile boolean servicesDiscovered;
        volatile CompletableFuture<OpResult> connectFuture;
        volatile PendingOp pendingOp;

        DeviceSession(String id) {
            this.id = id;
        }

        OpResult runOp(String tag, IntAction action) {
            opLock.lock();
            try {
                if (!connected || gatt == null) {
                    return OpResult.err(ERR_DEVICE_NOT_CONNECTED);
                }
                PendingOp op = new PendingOp(tag);
                pendingOp = op;
                int startStatus = action.run();
                if (startStatus != OK) {
                    return OpResult.err(startStatus);
                }
                return awaitFuture(op.future, -1);
            } finally {
                pendingOp = null;
                opLock.unlock();
            }
        }

        void completeOp(String tag, OpResult result) {
            PendingOp op = pendingOp;
            if (op != null && op.tag.equals(tag)) {
                op.future.complete(result);
            }
        }

        void failOp(OpResult result) {
            PendingOp op = pendingOp;
            if (op != null) {
                op.future.complete(result);
            }
        }

        void close() {
            connected = false;
            servicesDiscovered = false;
            CompletableFuture<OpResult> cf = connectFuture;
            if (cf != null) {
                cf.complete(OpResult.err(ERR_DISCONNECTED));
            }
            failOp(OpResult.err(ERR_DISCONNECTED));
            BluetoothGatt g = gatt;
            gatt = null;
            if (g != null) {
                try {
                    g.disconnect();
                } catch (SecurityException ignored) {
                }
                try {
                    g.close();
                } catch (SecurityException ignored) {
                }
            }
        }

        final BluetoothGattCallback callback =
                new BluetoothGattCallback() {
                    @Override
                    public void onConnectionStateChange(
                            BluetoothGatt g, int status, int newState) {
                        if (newState == BluetoothProfile.STATE_CONNECTED
                                && status == BluetoothGatt.GATT_SUCCESS) {
                            connected = true;
                            CompletableFuture<OpResult> cf = connectFuture;
                            if (cf != null) {
                                cf.complete(OpResult.ok());
                            }
                            safeOnConnectionState(id, true);
                        } else if (newState == BluetoothProfile.STATE_DISCONNECTED
                                || status != BluetoothGatt.GATT_SUCCESS) {
                            boolean wasConnected = connected;
                            connected = false;
                            servicesDiscovered = false;
                            sessions.remove(id, DeviceSession.this);
                            int err = status != BluetoothGatt.GATT_SUCCESS ? status : ERR_CONNECT_FAILED;
                            CompletableFuture<OpResult> cf = connectFuture;
                            if (cf != null && !cf.isDone()) {
                                cf.complete(OpResult.err(err));
                            }
                            failOp(OpResult.err(ERR_DISCONNECTED));
                            try {
                                g.close();
                            } catch (SecurityException ignored) {
                            }
                            if (wasConnected) {
                                safeOnConnectionState(id, false);
                            }
                        }
                    }

                    @Override
                    public void onServicesDiscovered(BluetoothGatt g, int status) {
                        completeOp("discover",
                                status == BluetoothGatt.GATT_SUCCESS
                                        ? OpResult.ok()
                                        : OpResult.err(status));
                    }

                    @Override
                    public void onReadRemoteRssi(BluetoothGatt g, int rssi, int status) {
                        completeOp("rssi",
                                status == BluetoothGatt.GATT_SUCCESS
                                        ? OpResult.okInt(rssi)
                                        : OpResult.err(status));
                    }

                    @Override
                    public void onMtuChanged(BluetoothGatt g, int mtu, int status) {
                        completeOp("mtu",
                                status == BluetoothGatt.GATT_SUCCESS
                                        ? OpResult.okInt(mtu)
                                        : OpResult.err(status));
                    }

                    @Override
                    public void onCharacteristicRead(
                            BluetoothGatt g,
                            BluetoothGattCharacteristic characteristic,
                            byte[] value,
                            int status) {
                        completeOp(opTag("read", characteristic),
                                status == BluetoothGatt.GATT_SUCCESS
                                        ? OpResult.okBytes(value != null ? value : new byte[0])
                                        : OpResult.err(status));
                    }

                    @SuppressWarnings("deprecation")
                    @Override
                    public void onCharacteristicRead(
                            BluetoothGatt g,
                            BluetoothGattCharacteristic characteristic,
                            int status) {
                        if (Build.VERSION.SDK_INT >= 33) {
                            return;
                        }
                        byte[] value = characteristic.getValue();
                        completeOp(opTag("read", characteristic),
                                status == BluetoothGatt.GATT_SUCCESS
                                        ? OpResult.okBytes(value != null ? value : new byte[0])
                                        : OpResult.err(status));
                    }

                    @Override
                    public void onCharacteristicWrite(
                            BluetoothGatt g,
                            BluetoothGattCharacteristic characteristic,
                            int status) {
                        completeOp(opTag("write", characteristic),
                                status == BluetoothGatt.GATT_SUCCESS
                                        ? OpResult.ok()
                                        : OpResult.err(status));
                    }

                    @Override
                    public void onCharacteristicChanged(
                            BluetoothGatt g,
                            BluetoothGattCharacteristic characteristic,
                            byte[] value) {
                        emitNotification(characteristic, value);
                    }

                    @SuppressWarnings("deprecation")
                    @Override
                    public void onCharacteristicChanged(
                            BluetoothGatt g, BluetoothGattCharacteristic characteristic) {
                        if (Build.VERSION.SDK_INT >= 33) {
                            return;
                        }
                        emitNotification(characteristic, characteristic.getValue());
                    }

                    @Override
                    public void onDescriptorRead(
                            BluetoothGatt g,
                            BluetoothGattDescriptor descriptor,
                            int status,
                            byte[] value) {
                        completeOp(opTag("readDescriptor", descriptor),
                                status == BluetoothGatt.GATT_SUCCESS
                                        ? OpResult.okBytes(value != null ? value : new byte[0])
                                        : OpResult.err(status));
                    }

                    @SuppressWarnings("deprecation")
                    @Override
                    public void onDescriptorRead(
                            BluetoothGatt g, BluetoothGattDescriptor descriptor, int status) {
                        if (Build.VERSION.SDK_INT >= 33) {
                            return;
                        }
                        byte[] value = descriptor.getValue();
                        completeOp(opTag("readDescriptor", descriptor),
                                status == BluetoothGatt.GATT_SUCCESS
                                        ? OpResult.okBytes(value != null ? value : new byte[0])
                                        : OpResult.err(status));
                    }

                    @Override
                    public void onDescriptorWrite(
                            BluetoothGatt g, BluetoothGattDescriptor descriptor, int status) {
                        completeOp(opTag("writeDescriptor", descriptor),
                                status == BluetoothGatt.GATT_SUCCESS
                                        ? OpResult.ok()
                                        : OpResult.err(status));
                    }

                    private void emitNotification(
                            BluetoothGattCharacteristic characteristic, byte[] value) {
                        BluetoothGattService svc = characteristic.getService();
                        if (svc == null) {
                            return;
                        }
                        WireWriter out = new WireWriter();
                        out.writeText(id);
                        out.writeText(uuidString(svc.getUuid()));
                        out.writeText(uuidString(characteristic.getUuid()));
                        out.writeU16(characteristic.getProperties() & 0xFFFF);
                        out.writeBytes(value != null ? value : new byte[0]);
                        safeOnNotification(out.toByteArray());
                    }
                };
    }

    private static final class WireReader {
        private final byte[] bytes;
        private int at;

        WireReader(byte[] bytes) {
            this.bytes = bytes != null ? bytes : new byte[0];
        }

        private void require(int n) {
            if (at + n > bytes.length) {
                throw new IllegalArgumentException("truncated wire payload");
            }
        }

        int readU8() {
            require(1);
            return bytes[at++] & 0xFF;
        }

        int readU16() {
            require(2);
            int lo = bytes[at++] & 0xFF;
            int hi = bytes[at++] & 0xFF;
            return lo | (hi << 8);
        }

        String readText() {
            int len = readU16();
            require(len);
            String text = new String(bytes, at, len, StandardCharsets.UTF_8);
            at += len;
            return text;
        }

        UUID readUuid() {
            return UUID.fromString(readText());
        }

        byte[] readBytes() {
            int len = readU16();
            require(len);
            byte[] slice = Arrays.copyOfRange(bytes, at, at + len);
            at += len;
            return slice;
        }

        List<UUID> readUuidList() {
            int count = readU16();
            List<UUID> out = new ArrayList<>(count);
            for (int i = 0; i < count; i++) {
                out.add(readUuid());
            }
            return out;
        }
    }

    private static final class WireWriter {
        private final ByteArrayOutputStream out = new ByteArrayOutputStream();

        void writeU8(int value) {
            out.write(value & 0xFF);
        }

        void writeU16(int value) {
            out.write(value & 0xFF);
            out.write((value >> 8) & 0xFF);
        }

        void writeU32(int value) {
            out.write(value & 0xFF);
            out.write((value >> 8) & 0xFF);
            out.write((value >> 16) & 0xFF);
            out.write((value >> 24) & 0xFF);
        }

        void writeRaw(byte[] bytes) {
            out.write(bytes, 0, bytes.length);
        }

        void writeBytes(byte[] bytes) {
            writeU16(bytes.length);
            out.write(bytes, 0, bytes.length);
        }

        void writeText(String text) {
            byte[] utf8 = text.getBytes(StandardCharsets.UTF_8);
            writeU16(utf8.length);
            out.write(utf8, 0, utf8.length);
        }

        void writeOptionalText(String text) {
            if (text == null) {
                writeU8(0);
            } else {
                writeU8(1);
                writeText(text);
            }
        }

        void writeOptionalI8(Byte value) {
            if (value == null) {
                writeU8(0);
            } else {
                writeU8(1);
                writeU8(value & 0xFF);
            }
        }

        void writeOptionalBytes(byte[] bytes) {
            if (bytes == null) {
                writeU8(0);
            } else {
                writeU8(1);
                writeBytes(bytes);
            }
        }

        byte[] toByteArray() {
            return out.toByteArray();
        }
    }
}
