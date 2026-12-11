// One synthetic participant against today's Bun server, over real tRPC and
// mediasoup transports. Query: ?server=…&token=…&role=sharer|voice&n=0..7
import { createTRPCClient, createWSClient, wsLink } from '@trpc/client';
import { Device } from 'mediasoup-client';
import type { Consumer, Producer } from 'mediasoup-client/types';

// StreamKind values from packages/shared/src/types.ts.
const AUDIO = 'audio';
const SCREEN = 'screen';

const params = new URLSearchParams(location.search);
const server = params.get('server') ?? 'http://127.0.0.1:4994';
const role = params.get('role') ?? 'voice';
const n = Number(params.get('n') ?? 0);

// The spike does not import the server's router type.
type AnyRouter = any;
const socket = createWSClient({
	url: server.replace('http:', 'ws:'),
	connectionParams: { token: params.get('token'), clientInstanceId: `spike-peer-${n}` },
});
const rpc = createTRPCClient<AnyRouter>({ links: [wsLink({ client: socket })] });
const handshake = await rpc.others.handshake.query();
const joined = await rpc.others.joinServer.query({ handshakeHash: handshake.handshakeHash });
const voiceChannel = joined.channels.find((channel: { type: string }) => channel.type === 'VOICE');
if (!voiceChannel) throw new Error('No voice channel');
const bootstrap = await rpc.voice.join.mutate({
	channelId: voiceChannel.id,
	state: { micMuted: false, soundMuted: false },
});
const device = new Device();
await device.load({ routerRtpCapabilities: bootstrap.routerRtpCapabilities });
const send = device.createSendTransport(bootstrap.producerTransportParams);
const receive = device.createRecvTransport(bootstrap.consumerTransportParams);
send.on('connect', ({ dtlsParameters }, done, fail) => {
	rpc.voice.connectProducerTransport.mutate({ transportId: send.id, dtlsParameters }).then(done, fail);
});
receive.on('connect', ({ dtlsParameters }, done, fail) => {
	rpc.voice.connectConsumerTransport.mutate({ transportId: receive.id, dtlsParameters }).then(done, fail);
});
send.on('produce', ({ rtpParameters, appData }, done, fail) => {
	rpc.voice.produce
		.mutate({ transportId: send.id, kind: appData.streamKind, rtpParameters })
		.then((id: string) => done({ id }), fail);
});

let producer: Producer;
if (role === 'sharer') {
	// Same content as the LiveKit loadgen: a static fine pattern with a moving
	// 192x108 block of noise, 1920x1080 at 30 fps.
	const [w, h] = [1920, 1080];
	const background = new OffscreenCanvas(w, h);
	const bg = background.getContext('2d');
	if (!bg) throw new Error('Canvas unavailable');
	const base = bg.createImageData(w, h);
	for (let i = 0; i < w * h; i++) {
		const [x, y] = [i % w, Math.floor(i / w)];
		const v = 40 + ((Math.floor(x / 6) + Math.floor(y / 12)) % 2) * 120 + Math.floor((x * 60) / w);
		base.data.set([v, v, v, 255], i * 4);
	}
	bg.putImageData(base, 0, 0);
	const canvas = document.createElement('canvas');
	canvas.width = w;
	canvas.height = h;
	document.body.append(canvas);
	const drawing = canvas.getContext('2d');
	if (!drawing) throw new Error('Canvas unavailable');
	const noise = drawing.createImageData(192, 108);
	let frame = 0;
	setInterval(() => {
		drawing.drawImage(background, 0, 0);
		crypto.getRandomValues(noise.data.subarray(0, 65536));
		crypto.getRandomValues(noise.data.subarray(65536));
		for (let i = 3; i < noise.data.length; i += 4) noise.data[i] = 255;
		drawing.putImageData(noise, (frame++ * 8) % (w - 192), 486);
	}, 1000 / 30);
	const track = canvas.captureStream(30).getVideoTracks()[0];
	if (!track) throw new Error('No canvas track');
	track.contentHint = 'detail';
	// Today's client prefers H264 for screen share, sends one L1T3 layer and caps
	// 1080p30 at 8.5 Mbit/s (video-producer-config.ts, video-bitrate-policy.ts).
	const codec = device.rtpCapabilities.codecs?.find((c) => c.mimeType.toLowerCase() === 'video/h264');
	producer = await send.produce({
		track,
		codec,
		encodings: [{ maxBitrate: 8_500_000, scalabilityMode: 'L1T3' }],
		codecOptions: { videoGoogleStartBitrate: 2800 },
		appData: { streamKind: SCREEN },
	});
	await rpc.voice.updateState.mutate({ sharingScreen: true });
} else {
	const audio = new AudioContext();
	await audio.resume();
	const oscillator = audio.createOscillator();
	const gain = audio.createGain();
	gain.gain.value = 0.3;
	oscillator.frequency.value = 220 + 55 * n;
	const output = audio.createMediaStreamDestination();
	oscillator.connect(gain).connect(output);
	oscillator.start();
	const track = output.stream.getAudioTracks()[0];
	if (!track) throw new Error('No tone track');
	producer = await send.produce({ track, appData: { streamKind: AUDIO } });
}

const consumers = new Map<string, Consumer>();
async function consume(remoteId: number, kind: string) {
	const key = `${kind}:${remoteId}`;
	if (consumers.has(key)) return;
	const p = await rpc.voice.consume.mutate({
		remoteId,
		kind,
		rtpCapabilities: device.rtpCapabilities,
		transportId: receive.id,
		paused: true,
	});
	const consumer = await receive.consume({
		id: p.consumerId,
		producerId: p.producerId,
		kind: kind === AUDIO ? 'audio' : 'video',
		rtpParameters: p.consumerRtpParameters,
	});
	consumers.set(key, consumer);
	// Attach a sink so Chromium decodes the media.
	const element = document.createElement(kind === AUDIO ? 'audio' : 'video');
	element.autoplay = true;
	element.muted = kind !== AUDIO;
	element.style.width = '64px';
	element.srcObject = new MediaStream([consumer.track]);
	document.body.append(element);
	await rpc.voice.resumeConsumer.mutate({ remoteId, kind, consumerId: consumer.id });
	await element.play().catch(() => {});
}
rpc.voice.onNewProducer.subscribe(undefined, {
	onData: (event: { kind: string; remoteId: number }) => {
		if (event.kind === AUDIO || event.kind === SCREEN) consume(event.remoteId, event.kind).catch(console.error);
	},
});
const existing = await rpc.voice.getProducers.query();
for (const id of existing.remoteAudioIds) await consume(id, AUDIO);
for (const id of existing.remoteScreenIds) await consume(id, SCREEN);

async function state() {
	const received = [];
	for (const [key, consumer] of consumers) {
		const stats = await consumer.getStats();
		for (const stat of stats.values()) {
			if (stat.type === 'inbound-rtp')
				received.push({
					key,
					bytes: stat.bytesReceived ?? 0,
					frames: stat.framesDecoded ?? 0,
					width: stat.frameWidth ?? 0,
					height: stat.frameHeight ?? 0,
					energy: stat.totalAudioEnergy ?? 0,
				});
		}
	}
	let sentBytes = 0;
	const layers = [];
	for (const stat of (await producer.getStats()).values()) {
		if (stat.type === 'outbound-rtp') {
			sentBytes += stat.bytesSent ?? 0;
			layers.push({
				width: stat.frameWidth,
				height: stat.frameHeight,
				fps: stat.framesPerSecond,
				encoder: stat.encoderImplementation,
				codec: producer.rtpParameters.codecs[0]?.mimeType,
			});
		}
	}
	return { userId: joined.ownUserId, received, sentBytes, layers };
}
Object.assign(window, { spikePeer: { state } });
