const project = process.env.SANITY_E2E_PROJECT_ID

function getResponse(page, path) {
  return page.waitForResponse((response) =>
    response.request().method() === 'GET' && new URL(response.url()).pathname.endsWith(path)
  )
}

async function passwordLogin(page, discovery, email) {
  await page.getByText('Email and password', {exact: true}).click()
  const form = page.locator('form:has(input[type=password])')
  await form.waitFor()
  const url = new URL(page.url())
  if (url.origin !== discovery.origin || !url.pathname.endsWith('/auth/login/password')) {
    throw new Error('Untrusted password provider')
  }
  const password = process.env.LIBERTY_STUDIO_PASSWORD
  if (!password) throw new Error('Missing login inputs')
  const [submission] = await Promise.all([
    page.waitForResponse((response) =>
      response.request().method() === 'POST' && new URL(response.url()).pathname === url.pathname
    ),
    form.evaluate((node, credentials) => {
      if (location.protocol !== 'https:' || new URL(node.action).origin !== location.origin ||
        node.method !== 'post') throw new Error('Invalid login form')
      node.elements.email.value = credentials.email
      node.elements.password.value = credentials.password
      node.requestSubmit()
    }, {email, password}),
  ])
  if (submission.status() !== 303) throw new Error('Password submission failed')
}

async function linkedLogin(page, discovery) {
  const [start, authorize, callback] = await Promise.all([
    getResponse(page, `/auth/login/oidc/${project}`),
    getResponse(page, '/authorize'),
    getResponse(page, '/auth/callback/oidc'),
    page.getByText('OpenID Connect', {exact: true}).click(),
  ])
  const issuer = new URL(authorize.url())
  const callbackUrl = new URL(callback.url())
  if (issuer.protocol !== 'https:' || issuer.hostname !== '127.0.0.1' ||
      callbackUrl.protocol !== 'https:' || discovery.hostname !== `${project}.${callbackUrl.hostname}` ||
      new URL(start.url()).origin !== callbackUrl.origin ||
      ![start, authorize, callback].every((response) => response.status() === 303)) {
    throw new Error('Unexpected authorization round trip')
  }
}

// Keep login inputs and one-time URLs out of Playwright diagnostics.
export async function signIn(page, baseURL, method) {
  let phase = 'provider picker'
  try {
    const [providers] = await Promise.all([getResponse(page, '/auth/providers'), page.goto(baseURL)])
    const discovery = new URL(providers.url())
    if (!providers.ok() || discovery.protocol !== 'https:' ||
        !discovery.hostname.startsWith(`${project}.`)) throw new Error('Providers unavailable')
    const email = process.env.LIBERTY_STUDIO_EMAIL
    if (!email) throw new Error('Missing login inputs')
    phase = `${method} session exchange`
    const [exchange, user] = await Promise.all([
      getResponse(page, '/auth/fetch'),
      page.waitForResponse((response) =>
        response.request().method() === 'GET' && response.ok() &&
          new URL(response.url()).pathname.endsWith('/users/me')
      ),
      {password: passwordLogin, oidc: linkedLogin}[method](page, discovery, email),
    ])
    if (!exchange.ok() || new URL(exchange.url()).origin !== discovery.origin) {
      throw new Error('Login failed')
    }
    phase = 'authenticated identity'
    const identity = await user.json()
    if (!identity.id || identity.email !== email) throw new Error('Unexpected identity')
    return identity.id
  } catch {
    await page.close()
    throw new Error(`Studio failed to sign in at the ${phase}`)
  }
}
