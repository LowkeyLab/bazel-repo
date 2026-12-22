import { provideHttpClient } from '@angular/common/http';
import { provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';

import { routes } from './app.routes';
import { AuthService } from './services/auth.service';

describe('Predix routes', () => {
  async function open(path: string, signedIn: boolean) {
    TestBed.configureTestingModule({
      providers: [
        provideRouter(routes),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: AuthService, useValue: { isAuthenticated: () => signedIn } },
      ],
    });
    const harness = await RouterTestingHarness.create(path);
    return harness.routeNativeElement;
  }

  it('links guests to login from the home page', async () => {
    const page = await open('/', false);
    expect(page?.querySelector('a[href="/login"]')?.textContent).toContain(
      'Sign in',
    );
  });

  it('redirects guests to login before creating a circle', async () => {
    const page = await open('/circles/new', false);
    expect(page?.querySelector('input[type="password"]')).toBeTruthy();
  });

  it.each([
    ['/circles/new', 'Create New Circle'],
    ['/circles/7/contest/new', 'Create New Contest'],
  ])('opens the creation form for members at %s', async (path, heading) => {
    const page = await open(path, true);
    expect(page?.querySelector('h1')?.textContent).toContain(heading);
  });
});
