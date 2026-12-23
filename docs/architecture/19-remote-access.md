# Remote access

<!-- ai-learning-stage: safety-operations -->
<!-- ai-learning-audience: operator,developer -->

<!-- ai-learning-navigation:start -->
Previous [Feishu and Lark](18-feishu-integration.md) |
[Architecture index](README.md)
<!-- ai-learning-navigation:end -->

## Set up an HTTPS address

Remote access starts disabled. An administrator can open **Home → Remote access**. The local web proxy must be reachable on `127.0.0.1` and accept forwarded HTTPS information from loopback.

1. Generate the device key in the console. The private key stays on the device.
2. Deploy the [relay](https://github.com/MatrixCoreX/agent-remote-access) and authorize the device public key.
3. Enter the HTTPS URL, host, port, account and verified Ed25519 server public key. Save and enable remote access.
4. Wait for the tunnel to connect. Open the HTTPS URL and sign in with the account on the device.

The device opens the SSH connection. Restrict the relay account to the specified reverse forwarding and keep the remote listener on loopback. Use a trusted relay because it terminates HTTPS and can read requests.

## Troubleshooting

| What you see | Next step |
| --- | --- |
| The relay shows an offline notice | Check the switch, device power and tunnel state at home. The relay may be unable to distinguish them. |
| Local access works but the remote address fails | Check the relay, DNS, certificate, authorized device key and pinned server key. |
| The login page appears | Use the device account. Keep private keys and administrator credentials private. |

Disabling access disconnects the tunnel. The local console remains available. Configure the offline page on the relay to show a notice while the tunnel is down.
